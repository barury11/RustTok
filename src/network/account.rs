//! Native account worker. All HTTP, QR credentials, CSPRNG and DPAPI work stay
//! off the window thread. No browser session or developer OAuth secret is used.

use super::{HttpClient, cookies::CookieSession};
use crate::{
    platform::storage,
    tiktok::{ImportError, auth::*},
};
use qrcode::{Color, EcLevel, QrCode};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};

// A server limit survives closing/reopening the modal in this process. It is
// never handled by clearing cookies, rotating the region or starting a new QR.
static RATE_LIMITED: AtomicBool = AtomicBool::new(false);
static RETRY_AT: AtomicU64 = AtomicU64::new(0);
// A cancelled, detached worker cannot publish an old DPAPI snapshot after a
// second modal clears the session. Persistence and local logout serialize here.
static ACCOUNT_WRITES: Mutex<()> = Mutex::new(());

/// The UI receives QR modules only. Debug cannot disclose the encoded URL.
#[derive(Clone)]
pub struct QrMatrix {
    side: usize,
    modules: Vec<bool>,
}

impl std::fmt::Debug for QrMatrix {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QrMatrix")
            .field("side", &self.side)
            .field("modules", &"[redacted]")
            .finish()
    }
}

impl QrMatrix {
    fn encode(payload: &[u8]) -> Result<Self, AccountProblem> {
        let qr = QrCode::with_error_correction_level(payload, EcLevel::M)
            .map_err(|_| AccountProblem::local("Adres kodu QR przekracza obsługiwany rozmiar."))?;
        let side = qr.width();
        if !(21..=177).contains(&side) || (side - 21) % 4 != 0 {
            return Err(AccountProblem::local("Nieprawidłowy rozmiar kodu QR."));
        }
        let modules = qr
            .into_colors()
            .into_iter()
            .map(|color| color == Color::Dark)
            .collect();
        Ok(Self { side, modules })
    }

    pub fn side(&self) -> usize {
        self.side
    }
    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        x < self.side && y < self.side && self.modules[y * self.side + x]
    }

    /// Four modules on every edge are reserved for QR's required quiet zone.
    pub fn full_side(&self) -> usize {
        self.side + 8
    }
}

#[derive(Clone, Debug)]
pub struct AccountProblem {
    pub message: String,
    pub kind: Option<AuthErrorKind>,
    pub retry_at_unix: Option<u64>,
}

impl AccountProblem {
    fn local(message: &str) -> Self {
        Self {
            message: message.into(),
            kind: None,
            retry_at_unix: None,
        }
    }

    fn cancelled() -> Self {
        Self {
            message: "Przerwano operację konta.".into(),
            kind: Some(AuthErrorKind::Stopped),
            retry_at_unix: None,
        }
    }

    fn is_cancelled(&self) -> bool {
        self.kind == Some(AuthErrorKind::Stopped)
    }

    fn protocol(message: &str) -> Self {
        Self {
            message: message.into(),
            kind: Some(AuthErrorKind::InvalidResponse),
            retry_at_unix: None,
        }
    }
}

impl From<AuthError> for AccountProblem {
    fn from(error: AuthError) -> Self {
        if error.kind == AuthErrorKind::RateLimited {
            RATE_LIMITED.store(true, Ordering::Relaxed);
            RETRY_AT.store(error.retry_at_unix.unwrap_or(0), Ordering::Relaxed);
        }
        Self {
            message: error.to_string(),
            kind: Some(error.kind),
            retry_at_unix: error.retry_at_unix,
        }
    }
}

impl From<ImportError> for AccountProblem {
    fn from(error: ImportError) -> Self {
        match error {
            ImportError::Cancelled => Self::cancelled(),
            ImportError::RateLimited { retry_at_unix } => {
                RATE_LIMITED.store(true, Ordering::Relaxed);
                RETRY_AT.store(retry_at_unix.unwrap_or(0), Ordering::Relaxed);
                rate_problem()
            }
            ImportError::TooLarge => Self {
                message: "Odpowiedź usługi konta przekracza dopuszczalny rozmiar.".into(),
                kind: Some(AuthErrorKind::TooLarge),
                retry_at_unix: None,
            },
            ImportError::AccessDenied { status } => {
                // A typed refusal of this account request must not become a
                // transient transport failure and restart QR polling/backoff.
                Self {
                    message: format!("Serwer odrzucił to żądanie konta (HTTP {status})."),
                    kind: Some(AuthErrorKind::Denied),
                    retry_at_unix: None,
                }
            }
            ImportError::VerificationRequired => Self {
                message: "Serwer wymaga dodatkowej weryfikacji żądania konta.".into(),
                kind: Some(AuthErrorKind::VerificationRequired),
                retry_at_unix: None,
            },
            ImportError::InvalidInput(_)
            | ImportError::Unavailable(_)
            | ImportError::UnexpectedMedia(_)
            | ImportError::Json(_) => {
                Self::protocol("Nieobsługiwany format lub kontekst usługi konta TikTok.")
            }
            // Do not interpolate an HTTP URL, response, cookie or server body.
            _ => Self::local("Nie udało się połączyć z usługą konta TikTok."),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountStage {
    Idle,
    Starting,
    AwaitingScan,
    Scanned,
    Verifying,
    Cancelled,
    Expired,
}

#[derive(Clone, Debug)]
pub enum AccountUpdate {
    Status {
        stage: AccountStage,
        message: String,
    },
    Qr {
        matrix: QrMatrix,
        expires_at_unix: u64,
    },
    Authenticated {
        identity: AccountIdentity,
        remembered: bool,
        persistence_error: Option<String>,
    },
    /// Local removal always runs; a remote acknowledgment is reported honestly.
    LoggedOut {
        server_acknowledged: bool,
        message: String,
    },
    Problem(AccountProblem),
}

#[derive(Clone, Debug)]
pub struct AccountEvent {
    pub operation: u64,
    pub update: AccountUpdate,
}

enum CommandKind {
    Verify(bool),
    Begin(bool),
    Remember(bool),
    Logout,
    Cancel,
    Stop,
}
struct Command {
    operation: u64,
    kind: CommandKind,
}

/// Poll events from a small UI timer. Closing never joins a blocking network
/// request on the UI thread: the bounded worker observes cancellation itself.
pub struct AccountService {
    commands: SyncSender<Command>,
    events: Receiver<AccountEvent>,
    cancel: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    latest_operation: Arc<AtomicU64>,
    operation: u64,
}

impl AccountService {
    pub fn new(session: CookieSession, data_root: PathBuf) -> Result<Self, AccountProblem> {
        let (commands, incoming) = mpsc::sync_channel(8);
        let (outgoing, events) = mpsc::sync_channel(16);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let shutdown = Arc::new(AtomicBool::new(false));
        let worker_shutdown = shutdown.clone();
        let latest_operation = Arc::new(AtomicU64::new(0));
        let worker_latest = latest_operation.clone();
        thread::Builder::new()
            .name("rusttok-account".into())
            .spawn(move || {
                run_worker(
                    session,
                    data_root,
                    incoming,
                    outgoing,
                    worker_cancel,
                    worker_shutdown,
                    worker_latest,
                );
            })
            .map_err(|_| AccountProblem::local("Nie można uruchomić obsługi konta."))?;
        Ok(Self {
            commands,
            events,
            cancel,
            shutdown,
            latest_operation,
            operation: 0,
        })
    }

    fn command(&mut self, kind: CommandKind) -> Result<u64, AccountProblem> {
        self.operation = self
            .operation
            .checked_add(1)
            .ok_or_else(|| AccountProblem::local("Zakończ i otwórz ponownie okno konta."))?;
        self.latest_operation
            .store(self.operation, Ordering::Release);
        self.cancel.store(true, Ordering::Relaxed);
        self.commands
            .try_send(Command {
                operation: self.operation,
                kind,
            })
            .map_err(|_| AccountProblem::local("Poprzednia operacja konta jeszcze się kończy."))?;
        Ok(self.operation)
    }

    pub fn verify(&mut self, remember: bool) -> Result<u64, AccountProblem> {
        self.command(CommandKind::Verify(remember))
    }
    pub fn begin(&mut self, remember: bool) -> Result<u64, AccountProblem> {
        self.command(CommandKind::Begin(remember))
    }
    pub fn logout(&mut self) -> Result<u64, AccountProblem> {
        self.command(CommandKind::Logout)
    }
    pub fn cancel(&mut self) -> Result<u64, AccountProblem> {
        self.command(CommandKind::Cancel)
    }
    pub fn remember(&self, remember: bool) -> Result<(), AccountProblem> {
        self.commands
            .try_send(Command {
                operation: self.operation,
                kind: CommandKind::Remember(remember),
            })
            .map_err(|_| AccountProblem::local("Nie można jeszcze zmienić zapisu sesji."))
    }
    pub fn try_event(&self) -> Result<AccountEvent, TryRecvError> {
        self.events.try_recv()
    }
}

impl Drop for AccountService {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        self.cancel.store(true, Ordering::Relaxed);
        let _ = self.commands.try_send(Command {
            operation: self.operation,
            kind: CommandKind::Stop,
        });
    }
}

struct Clock(Instant);
impl Clock {
    fn now(&self) -> AuthTime {
        AuthTime {
            unix_seconds: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            monotonic_millis: self.0.elapsed().as_millis().min(u64::MAX as u128) as u64,
        }
    }
}

fn emit(output: &SyncSender<AccountEvent>, operation: u64, update: AccountUpdate) -> bool {
    output.try_send(AccountEvent { operation, update }).is_ok()
}

fn status(
    output: &SyncSender<AccountEvent>,
    operation: u64,
    stage: AccountStage,
    message: &str,
) -> bool {
    emit(
        output,
        operation,
        AccountUpdate::Status {
            stage,
            message: message.into(),
        },
    )
}

fn rate_problem() -> AccountProblem {
    AccountProblem {
        message: "TikTok ograniczył próby logowania. Dalsze próby w tej sesji aplikacji zostały zatrzymane.".into(),
        kind: Some(AuthErrorKind::RateLimited),
        retry_at_unix: match RETRY_AT.load(Ordering::Relaxed) { 0 => None, value => Some(value) },
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), AccountProblem> {
    if cancel.load(Ordering::Relaxed) {
        Err(AccountProblem::cancelled())
    } else {
        Ok(())
    }
}

fn nonce() -> Result<Secret, AccountProblem> {
    let mut random = [0u8; 32];
    // SAFETY: the output slice is valid for its full length and the system RNG
    // flag explicitly permits a null algorithm provider. No fallback RNG exists.
    unsafe { BCryptGenRandom(None, &mut random, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }
        .ok()
        .map_err(|_| {
            AccountProblem::local("System Windows nie utworzył bezpiecznego kodu logowania.")
        })?;
    let mut encoded = String::with_capacity(64);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in random {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 15) as usize] as char);
    }
    Secret::new(encoded).map_err(Into::into)
}

/// At most three ordinary, validated redirects; never replay a protocol
/// domain-change/new_params response or a POST rewritten to GET.
fn dispatch(
    client: &HttpClient,
    mut request: AuthRequest,
    cancel: &AtomicBool,
) -> Result<super::winhttp::AccountReply, AccountProblem> {
    for hop in 0..=3 {
        check_cancel(cancel)?;
        let reply = client.auth_request(&request, cancel)?;
        check_cancel(cancel)?;
        if matches!(reply.status, 301 | 302 | 303 | 307 | 308) {
            if hop == 3 {
                return Err(AccountProblem::protocol(
                    "Usługa konta przekroczyła limit przekierowań.",
                ));
            }
            let target = reply.location.as_ref().ok_or_else(|| {
                AccountProblem::protocol("Niekompletne przekierowanie usługi konta.")
            })?;
            request.url = validate_redirect(&request, target.as_str(), reply.status)?;
            continue;
        }
        return Ok(reply);
    }
    unreachable!("bounded loop returns on its last iteration")
}

/// Can also be used by startup restoration. It only verifies the current jar;
/// no saved identity or session cookie is accepted in place of this response.
pub fn verify_session(
    client: &HttpClient,
    cancel: &AtomicBool,
) -> Result<AccountIdentity, AccountProblem> {
    verify_with_context(
        client,
        &AuthContext::default(),
        cancel,
        &Clock(Instant::now()),
    )
}

fn verify_with_context(
    client: &HttpClient,
    context: &AuthContext,
    cancel: &AtomicBool,
    clock: &Clock,
) -> Result<AccountIdentity, AccountProblem> {
    let epoch = client.cookie_session().epoch()?;
    let reply = dispatch(client, session_request(context, true)?, cancel)?;
    let identity = parse_account_info(
        &reply.bytes,
        reply.status,
        reply.retry_after.as_deref(),
        clock.now(),
    )?;
    check_cancel(cancel)?;
    if client.cookie_session().epoch()? != epoch {
        return Err(AccountProblem::cancelled());
    }
    Ok(identity)
}

fn persist(
    root: &std::path::Path,
    session: &CookieSession,
    remember: bool,
    expected_epoch: u64,
    cancel: &AtomicBool,
) -> Result<(), AccountProblem> {
    let _guard = ACCOUNT_WRITES
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    check_cancel(cancel)?;
    if session.epoch()? != expected_epoch {
        return Err(AccountProblem::cancelled());
    }
    let result = if remember {
        storage::save_account_session(root, session)
    } else {
        storage::remove_account_session(root)
    };
    result.map_err(|message| AccountProblem::local(&message))
}

fn authenticated_update(
    root: &std::path::Path,
    session: &CookieSession,
    remember: bool,
    identity: AccountIdentity,
    expected_epoch: u64,
    cancel: &AtomicBool,
) -> Result<AccountUpdate, AccountProblem> {
    let persistence_error = match persist(root, session, remember, expected_epoch, cancel) {
        Err(error) if error.is_cancelled() => return Err(error),
        Err(error) => Some(error.message),
        Ok(()) => None,
    };
    check_cancel(cancel)?;
    if session.epoch()? != expected_epoch {
        return Err(AccountProblem::cancelled());
    }
    Ok(AccountUpdate::Authenticated {
        identity,
        remembered: remember && persistence_error.is_none(),
        persistence_error,
    })
}

fn clear_local(
    root: &std::path::Path,
    session: &CookieSession,
    expected_epoch: Option<u64>,
) -> Result<(), AccountProblem> {
    let _guard = ACCOUNT_WRITES
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if let Some(epoch) = expected_epoch
        && session.epoch()? != epoch
    {
        return Err(AccountProblem::cancelled());
    }
    let memory_result = session.clear().map_err(AccountProblem::from);
    let disk_result =
        storage::remove_account_session(root).map_err(|message| AccountProblem::local(&message));
    memory_result.and(disk_result)
}

fn forget_saved(root: &std::path::Path, cancel: &AtomicBool) -> Result<(), AccountProblem> {
    let _guard = ACCOUNT_WRITES
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    check_cancel(cancel)?;
    storage::remove_account_session(root).map_err(|message| AccountProblem::local(&message))
}

struct ActiveFlow {
    flow: QrFlow,
    hosts: Vec<AuthHost>,
    operation: u64,
    last_phase: QrState,
    epoch: u64,
}

fn begin_flow(
    client: &HttpClient,
    cancel: &AtomicBool,
    clock: &Clock,
) -> Result<(QrFlow, AuthContext, Vec<AuthHost>), AccountProblem> {
    if RATE_LIMITED.load(Ordering::Relaxed) {
        return Err(rate_problem());
    }
    let page = dispatch(client, bootstrap_request(), cancel)?;
    if page.status != 200 {
        return Err(AccountProblem::local(
            "Nie udało się pobrać konfiguracji logowania TikToka.",
        ));
    }
    let bootstrap = parse_login_page(&page.bytes)?;
    let context = AuthContext {
        guest_device_id: bootstrap.guest_device_id,
        csrf_token: bootstrap.csrf_token,
        ..AuthContext::default()
    };
    let reply = dispatch(client, qr_init_request(&context)?, cancel)?;
    let init = parse_qr_init(
        &reply.bytes,
        reply.status,
        reply.retry_after.as_deref(),
        clock.now(),
    )?;
    let flow = QrFlow::begin_for_app(init, nonce()?, &bootstrap.app_type, clock.now())?;
    Ok((flow, context, bootstrap.poll_hosts))
}

fn run_worker(
    session: CookieSession,
    root: PathBuf,
    incoming: Receiver<Command>,
    output: SyncSender<AccountEvent>,
    cancel: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    latest_operation: Arc<AtomicU64>,
) {
    let clock = Clock(Instant::now());
    let mut client = None;
    let mut context = AuthContext::default();
    let mut active: Option<ActiveFlow> = None;
    let mut identity: Option<AccountIdentity> = None;
    let mut identity_epoch = None;
    let mut remember = false;
    let mut logout_host = AuthHost::Www;
    loop {
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        match incoming.recv_timeout(Duration::from_millis(100)) {
            Ok(command) => {
                if matches!(command.kind, CommandKind::Logout)
                    && (shutdown.load(Ordering::Acquire)
                        || command.operation != latest_operation.load(Ordering::Acquire))
                {
                    // A user-requested logout keeps its local cleanup even
                    // when the window closes before the worker starts it.
                    let _ = clear_local(&root, &session, None);
                    continue;
                }
                if shutdown.load(Ordering::Acquire) || matches!(command.kind, CommandKind::Stop) {
                    break;
                }
                if command.operation != latest_operation.load(Ordering::Acquire) {
                    continue;
                }
                if let CommandKind::Remember(value) = command.kind {
                    remember = value;
                    let outcome = if let Some(epoch) = identity_epoch {
                        persist(&root, &session, value, epoch, &cancel)
                    } else if !value {
                        forget_saved(&root, &cancel)
                    } else {
                        Ok(())
                    };
                    if let Err(error) = outcome {
                        let _ = emit(&output, command.operation, AccountUpdate::Problem(error));
                    }
                    continue;
                }
                active = None;
                cancel.store(false, Ordering::Relaxed);
                // Drop can race this reset. Its independent latch is never
                // reset by a queued command from an already-closed window.
                if shutdown.load(Ordering::Acquire) {
                    cancel.store(true, Ordering::Relaxed);
                    break;
                }
                if command.operation != latest_operation.load(Ordering::Acquire) {
                    cancel.store(true, Ordering::Relaxed);
                    continue;
                }
                if matches!(command.kind, CommandKind::Cancel) {
                    if !status(
                        &output,
                        command.operation,
                        AccountStage::Cancelled,
                        "Oczekiwanie na logowanie zostało przerwane.",
                    ) {
                        break;
                    }
                    continue;
                }
                if client.is_none() && !matches!(command.kind, CommandKind::Logout) {
                    match HttpClient::with_session(session.clone()) {
                        Ok(value) => client = Some(value),
                        Err(error) => {
                            if !emit(
                                &output,
                                command.operation,
                                AccountUpdate::Problem(error.into()),
                            ) {
                                break;
                            }
                            continue;
                        }
                    }
                }
                match command.kind {
                    CommandKind::Verify(value) => {
                        let http = client.as_ref().expect("created above");
                        remember = value;
                        let expected_epoch = match session.epoch() {
                            Ok(epoch) => epoch,
                            Err(error) => {
                                if !emit(
                                    &output,
                                    command.operation,
                                    AccountUpdate::Problem(error.into()),
                                ) {
                                    break;
                                }
                                continue;
                            }
                        };
                        if RATE_LIMITED.load(Ordering::Relaxed) {
                            if !emit(
                                &output,
                                command.operation,
                                AccountUpdate::Problem(rate_problem()),
                            ) {
                                break;
                            }
                            continue;
                        }
                        if !status(
                            &output,
                            command.operation,
                            AccountStage::Verifying,
                            "Sprawdzanie własnej sesji w TikToku…",
                        ) {
                            break;
                        }
                        match verify_with_context(http, &context, &cancel, &clock) {
                            Ok(account) => {
                                match authenticated_update(
                                    &root,
                                    &session,
                                    remember,
                                    account.clone(),
                                    expected_epoch,
                                    &cancel,
                                ) {
                                    Ok(update) => {
                                        identity = Some(account);
                                        identity_epoch = Some(expected_epoch);
                                        if !emit(&output, command.operation, update) {
                                            break;
                                        }
                                    }
                                    Err(error) => {
                                        if !emit(
                                            &output,
                                            command.operation,
                                            AccountUpdate::Problem(error),
                                        ) {
                                            break;
                                        }
                                    }
                                }
                            }
                            Err(error) if error.kind == Some(AuthErrorKind::SessionExpired) => {
                                identity = None;
                                identity_epoch = None;
                                if let Err(error) =
                                    clear_local(&root, &session, Some(expected_epoch))
                                {
                                    if !emit(
                                        &output,
                                        command.operation,
                                        AccountUpdate::Problem(error),
                                    ) {
                                        break;
                                    }
                                    continue;
                                }
                                if !status(
                                    &output,
                                    command.operation,
                                    AccountStage::Idle,
                                    "Sesja nie jest zalogowana. Możesz utworzyć kod QR.",
                                ) {
                                    break;
                                }
                            }
                            Err(error) => {
                                if !emit(&output, command.operation, AccountUpdate::Problem(error))
                                {
                                    break;
                                }
                            }
                        }
                    }
                    CommandKind::Begin(value) => {
                        let http = client.as_ref().expect("created above");
                        remember = value;
                        let expected_epoch = match session.epoch() {
                            Ok(epoch) => epoch,
                            Err(error) => {
                                if !emit(
                                    &output,
                                    command.operation,
                                    AccountUpdate::Problem(error.into()),
                                ) {
                                    break;
                                }
                                continue;
                            }
                        };
                        if identity.is_some() {
                            if !emit(
                                &output,
                                command.operation,
                                AccountUpdate::Problem(AccountProblem::local(
                                    "Najpierw wyloguj bieżące konto.",
                                )),
                            ) {
                                break;
                            }
                            continue;
                        }
                        if !status(
                            &output,
                            command.operation,
                            AccountStage::Starting,
                            "Pobieranie kodu QR z TikToka…",
                        ) {
                            break;
                        }
                        match begin_flow(http, &cancel, &clock) {
                            Ok((flow, ctx, hosts)) => {
                                if cancel.load(Ordering::Relaxed)
                                    || session.epoch().ok() != Some(expected_epoch)
                                {
                                    continue;
                                }
                                match QrMatrix::encode(flow.scan_url().expose().as_str().as_bytes())
                                {
                                    Ok(matrix) => {
                                        if !emit(
                                            &output,
                                            command.operation,
                                            AccountUpdate::Qr {
                                                matrix,
                                                expires_at_unix: flow.expires_at_unix(),
                                            },
                                        ) {
                                            break;
                                        }
                                        context = ctx;
                                        active = Some(ActiveFlow {
                                            flow,
                                            hosts,
                                            operation: command.operation,
                                            last_phase: QrState::AwaitingScan,
                                            epoch: expected_epoch,
                                        });
                                        if !status(
                                            &output,
                                            command.operation,
                                            AccountStage::AwaitingScan,
                                            "Zeskanuj kod w aplikacji TikTok i potwierdź logowanie na telefonie.",
                                        ) {
                                            break;
                                        }
                                    }
                                    Err(error) => {
                                        if !emit(
                                            &output,
                                            command.operation,
                                            AccountUpdate::Problem(error),
                                        ) {
                                            break;
                                        }
                                    }
                                }
                            }
                            Err(error) => {
                                if !emit(&output, command.operation, AccountUpdate::Problem(error))
                                {
                                    break;
                                }
                            }
                        }
                    }
                    CommandKind::Logout => {
                        if client.is_none() {
                            client = HttpClient::with_session(session.clone()).ok();
                        }
                        let acknowledged = if RATE_LIMITED.load(Ordering::Relaxed) {
                            false
                        } else {
                            let response = logout_request(logout_host, &context)
                                .map_err(AccountProblem::from)
                                .and_then(|request| {
                                    let http = client.as_ref().ok_or_else(|| {
                                        AccountProblem::local("Usługa konta jest niedostępna.")
                                    })?;
                                    dispatch(http, request, &cancel)
                                })
                                .and_then(|reply| {
                                    parse_logout_response(
                                        &reply.bytes,
                                        reply.status,
                                        reply.retry_after.as_deref(),
                                        clock.now(),
                                    )
                                    .map_err(AccountProblem::from)
                                });
                            response.is_ok()
                        };
                        // User requested logout: local removal is attempted even
                        // if the server is offline, refuses, or the dialog closes.
                        identity = None;
                        identity_epoch = None;
                        let cleared = clear_local(&root, &session, None);
                        let message = if acknowledged {
                            "Wylogowano konto i usunięto jego lokalną sesję."
                        } else {
                            "Usunięto lokalną sesję. TikTok nie potwierdził wylogowania po stronie serwera."
                        };
                        if let Err(error) = cleared {
                            if !emit(&output, command.operation, AccountUpdate::Problem(error)) {
                                break;
                            }
                        } else if !emit(
                            &output,
                            command.operation,
                            AccountUpdate::LoggedOut {
                                server_acknowledged: acknowledged,
                                message: message.into(),
                            },
                        ) {
                            break;
                        }
                    }
                    CommandKind::Remember(_) | CommandKind::Cancel | CommandKind::Stop => {
                        unreachable!()
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        let Some(mut progress) = active.take() else {
            continue;
        };
        if cancel.load(Ordering::Relaxed) {
            continue;
        }
        if session.epoch().ok() != Some(progress.epoch) {
            if !emit(
                &output,
                progress.operation,
                AccountUpdate::Problem(AccountProblem::cancelled()),
            ) {
                break;
            }
            continue;
        }
        let now = clock.now();
        if let Err(error) = progress.flow.tick(now) {
            if !emit(
                &output,
                progress.operation,
                AccountUpdate::Problem(error.into()),
            ) {
                break;
            }
            continue;
        }
        if progress.flow.state() == &QrState::Expired {
            if !status(
                &output,
                progress.operation,
                AccountStage::Expired,
                "Kod QR wygasł. Nowy kod powstanie dopiero po naciśnięciu przycisku.",
            ) {
                break;
            }
            continue;
        }
        if now.monotonic_millis < progress.flow.next_poll_monotonic() {
            active = Some(progress);
            continue;
        }
        let requests = match progress.flow.poll_requests(&progress.hosts, &context, now) {
            Ok(value) => value,
            Err(error) => {
                if !emit(
                    &output,
                    progress.operation,
                    AccountUpdate::Problem(error.into()),
                ) {
                    break;
                }
                continue;
            }
        };
        let http = client.as_ref().expect("flow owns a live client");
        let mut observations = Vec::new();
        let mut transport_error = None;
        for request in requests {
            let host =
                AuthHost::from_origin(request.url.expose().origin().ascii_serialization().as_str());
            match dispatch(http, request, &cancel) {
                Ok(reply) => {
                    let parsed = progress.flow.parse_poll(
                        &reply.bytes,
                        reply.status,
                        reply.retry_after.as_deref(),
                        clock.now(),
                    );
                    let confirmed = parsed
                        .as_ref()
                        .is_ok_and(|value| value.phase == QrPhase::ConfirmationReported);
                    if confirmed && let Ok(host) = host {
                        logout_host = host;
                    }
                    let stop = match &parsed {
                        Ok(value) => value.phase.ends_poll_batch(),
                        Err(error) => error.kind != AuthErrorKind::ServerUnavailable,
                    };
                    observations.push(parsed);
                    if stop {
                        break;
                    } // Never continue after refusal, expiry, unknown state or confirmation.
                }
                Err(error) => {
                    transport_error = Some(error);
                    break;
                }
            }
        }
        if let Some(error) = transport_error {
            if error.is_cancelled() {
                continue;
            }
            if error.kind.is_some() {
                if !emit(&output, progress.operation, AccountUpdate::Problem(error)) {
                    break;
                }
                continue;
            }
            if let Err(error) = progress.flow.transport_failure(clock.now()) {
                if !emit(
                    &output,
                    progress.operation,
                    AccountUpdate::Problem(error.into()),
                ) {
                    break;
                }
            } else {
                active = Some(progress);
            }
            continue;
        }
        if let Err(error) = progress.flow.complete_poll(&observations, clock.now()) {
            if !emit(
                &output,
                progress.operation,
                AccountUpdate::Problem(error.into()),
            ) {
                break;
            }
            continue;
        }
        match progress.flow.state() {
            QrState::AwaitingScan | QrState::Scanned => {
                if progress.last_phase != *progress.flow.state() {
                    if !status(
                        &output,
                        progress.operation,
                        AccountStage::Scanned,
                        "Kod zeskanowany. Potwierdź logowanie w aplikacji TikTok.",
                    ) {
                        break;
                    }
                    progress.last_phase = progress.flow.state().clone();
                }
                active = Some(progress);
            }
            QrState::RequiresSessionVerification => {
                if !status(
                    &output,
                    progress.operation,
                    AccountStage::Verifying,
                    "TikTok zgłosił potwierdzenie. Sprawdzanie własnej sesji konta…",
                ) {
                    break;
                }
                let verification = (|| -> Result<AccountIdentity, AccountProblem> {
                    for request in progress
                        .flow
                        .auth_broadcast_requests(&progress.hosts, &context)?
                    {
                        let reply = dispatch(http, request, &cancel)?;
                        parse_auth_broadcast_response(
                            &reply.bytes,
                            reply.status,
                            reply.retry_after.as_deref(),
                            clock.now(),
                        )?;
                    }
                    verify_with_context(http, &context, &cancel, &clock)
                })();
                match verification {
                    Ok(account) => {
                        match authenticated_update(
                            &root,
                            &session,
                            remember,
                            account.clone(),
                            progress.epoch,
                            &cancel,
                        ) {
                            Ok(update) => {
                                identity = Some(account);
                                identity_epoch = Some(progress.epoch);
                                if !emit(&output, progress.operation, update) {
                                    break;
                                }
                            }
                            Err(error) => {
                                if !emit(&output, progress.operation, AccountUpdate::Problem(error))
                                {
                                    break;
                                }
                            }
                        }
                    }
                    Err(error) => {
                        if !emit(&output, progress.operation, AccountUpdate::Problem(error)) {
                            break;
                        }
                    }
                }
            }
            QrState::Expired => {
                if !status(
                    &output,
                    progress.operation,
                    AccountStage::Expired,
                    "Kod QR wygasł. Utwórz nowy kod ręcznie.",
                ) {
                    break;
                }
            }
            QrState::Refused => {
                if !emit(
                    &output,
                    progress.operation,
                    AccountUpdate::Problem(AccountProblem::local(
                        "Logowanie zostało odrzucone w aplikacji TikTok.",
                    )),
                ) {
                    break;
                }
            }
            _ => {
                if !emit(
                    &output,
                    progress.operation,
                    AccountUpdate::Problem(AccountProblem::local(
                        "Nieobsługiwany stan logowania. Sesja nie została uznana za zalogowaną.",
                    )),
                ) {
                    break;
                }
            }
        }
    }
    // Drop's shutdown latch can stop the loop before a queued Logout reaches
    // recv_timeout. Finish only its local removal, without new network work.
    if shutdown.load(Ordering::Acquire)
        && incoming
            .try_iter()
            .any(|command| matches!(command.kind, CommandKind::Logout))
    {
        let _ = clear_local(&root, &session, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_refusals_never_become_transient_qr_transport_failures() {
        for status in [401, 403] {
            let problem = AccountProblem::from(ImportError::AccessDenied { status });
            assert_eq!(problem.kind, Some(AuthErrorKind::Denied));
            assert!(problem.retry_at_unix.is_none());
        }
        let problem = AccountProblem::from(ImportError::VerificationRequired);
        assert_eq!(problem.kind, Some(AuthErrorKind::VerificationRequired));
        assert!(problem.retry_at_unix.is_none());
        assert!(
            AccountProblem::from(ImportError::Network("Synthetic transport failure".into()))
                .kind
                .is_none()
        );
    }

    #[test]
    fn synthetic_qr_geometry_has_quiet_zone_and_no_secret_debug() {
        // Explicitly a local geometry fixture, never a login URL or credential.
        let matrix = QrMatrix::encode(b"RustTok offline QR geometry test only").unwrap();
        assert!((21..=177).contains(&matrix.side()));
        assert_eq!(matrix.full_side(), matrix.side() + 8);
        assert!(matrix.is_dark(0, 0));
        assert!(!matrix.is_dark(matrix.side(), 0));
        assert!(!format!("{matrix:?}").contains("offline QR"));
    }

    #[test]
    fn old_epoch_or_cancelled_worker_cannot_publish_account_snapshot() {
        let session = CookieSession::default();
        let root = std::env::temp_dir().join(format!(
            "rusttok-account-epoch-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let epoch = session.epoch().unwrap();
        let cancel = AtomicBool::new(true);
        assert!(
            persist(&root, &session, true, epoch, &cancel)
                .unwrap_err()
                .is_cancelled()
        );
        assert!(!root.exists());
        cancel.store(false, Ordering::Relaxed);
        session.clear().unwrap();
        assert!(
            persist(&root, &session, true, epoch, &cancel)
                .unwrap_err()
                .is_cancelled()
        );
        assert!(!root.exists());
    }

    #[test]
    fn stale_begin_is_discarded_before_http_and_closed_logout_still_clears() {
        let session = CookieSession::default();
        let origin = url::Url::parse("https://www.tiktok.com/").unwrap();
        session
            .receive(
                &origin,
                "sessionid=synthetic-worker-test-only; Path=/; Secure",
            )
            .unwrap();
        let root = std::env::temp_dir().join(format!(
            "rusttok-account-queue-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let (input, commands) = mpsc::sync_channel(8);
        let (output, events) = mpsc::sync_channel(16);
        input
            .send(Command {
                operation: 1,
                kind: CommandKind::Begin(false),
            })
            .unwrap();
        input
            .send(Command {
                operation: 2,
                kind: CommandKind::Cancel,
            })
            .unwrap();
        input
            .send(Command {
                operation: 2,
                kind: CommandKind::Stop,
            })
            .unwrap();
        run_worker(
            session.clone(),
            root.clone(),
            commands,
            output,
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicU64::new(2)),
        );
        let updates: Vec<_> = events.try_iter().collect();
        assert_eq!(updates.len(), 1);
        assert!(matches!(
            updates[0].update,
            AccountUpdate::Status {
                stage: AccountStage::Cancelled,
                ..
            }
        ));
        assert!(!root.exists());
        assert!(session.request_header(&origin).unwrap().is_some());

        // No HttpClient is constructed on this already-closed path. A queued
        // explicit logout still erases the owned jar and encrypted snapshot.
        storage::save_account_session(&root, &session).unwrap();
        let (input, commands) = mpsc::sync_channel(8);
        let (output, _events) = mpsc::sync_channel(16);
        input
            .send(Command {
                operation: 3,
                kind: CommandKind::Logout,
            })
            .unwrap();
        run_worker(
            session.clone(),
            root.clone(),
            commands,
            output,
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicU64::new(3)),
        );
        assert!(session.request_header(&origin).unwrap().is_none());
        assert!(!root.join("account.dpapi").exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
