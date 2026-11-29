//! Optional, read-only public subtitle probe using the native Windows client.
//! Usage: cargo run --release --example caption_probe -- report.json
//! A service refusal or unavailable track is reported as passed=false, exit 0.
//! This verifies transport and parsing only, never caption UI or account access.

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("caption_probe requires Windows (native WinHTTP transport).");
    std::process::ExitCode::from(2)
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    match probe::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
mod probe {
    use rusttok::{
        captions::{self, CaptionError, CaptionFormat, MAX_CAPTION_BYTES},
        network::{HttpClient, RequestPolicy},
        tiktok::{self, BrowseRequest, ImportError, captions::validate_caption_url},
    };
    use serde_json::{Value, json};
    use std::{
        path::PathBuf,
        sync::atomic::AtomicBool,
        time::{Instant, SystemTime, UNIX_EPOCH},
    };

    // This public example is listed by the primary yt-dlp TikTok extractor.
    // Its past use is not a claim that captions remain available today.
    const SAMPLE_POST: &str = "https://www.tiktok.com/@hankgreen1/video/7047596209028074758";
    const SAMPLE_ID: &str = "7047596209028074758";

    pub fn run() -> Result<(), String> {
        let mut arguments = std::env::args_os().skip(1);
        let output = arguments
            .next()
            .map(PathBuf::from)
            .ok_or("Usage: caption_probe <report.json>")?;
        if arguments.next().is_some() {
            return Err("Usage: caption_probe <report.json>".into());
        }
        let started = Instant::now();
        let started_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "System clock predates the Unix epoch.")?
            .as_millis();
        let mut report = json!({
            "schema_version":1,
            "mode":"native_public_caption_probe",
            "platform":"windows",
            "source":"live_public_tiktok",
            "post_id":SAMPLE_ID,
            "started_unix_ms":started_unix_ms,
            "elapsed_ms":0,
            "session":"single_native_guest_session",
            "attempted":false,
            "passed":false,
            "available":false,
            "status":"not_attempted",
            "stage":"initialize",
            "error":null,
            "refusal_observed":false,
            "post_identity_verified":false,
            "post_body_bytes":null,
            "post_empty_response":null,
            "track_count":null,
            "published_track_available":false,
            "caption_request_attempted":false,
            "logical_request_count":0,
            "language":null,
            "format":null,
        });
        let detail_fields = json!({
            "body_bytes":null,
            "empty_response":null,
            "cue_count":null,
            "duration_ms":null,
            "duration_seconds":null,
            "duration_semantics":"maximum_cue_end_time",
            "first_cue_start_ms":null,
            "max_cue_text_bytes":null,
            "post_latency_ms":null,
            "caption_download_ms":null,
            "caption_parse_ms":null,
            "limits":{"caption_bytes":MAX_CAPTION_BYTES,"caption_requests":1},
            "retry_count":0,
            "metadata_refresh_count":0,
            "browser_used":false,
            "proxy_service_used":false,
            "account_actions_performed":false,
            "user_interface_verified":false,
            "caption_overlay_verified":false
        });
        report
            .as_object_mut()
            .expect("literal report object")
            .extend(
                detail_fields
                    .as_object()
                    .expect("literal detail object")
                    .clone(),
            );
        observe(&mut report);
        report["elapsed_ms"] = json!(started.elapsed().as_millis());
        if let Some(parent) = output.parent().filter(|path| !path.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|_| "Could not create report directory.")?;
        }
        let bytes = serde_json::to_vec_pretty(&report)
            .map_err(|_| "Could not serialize caption probe report.")?;
        std::fs::write(output, bytes).map_err(|_| "Could not save caption probe report.")?;
        println!(
            "Optional native caption probe: attempted={}, passed={}, status={}, elapsed={} ms.",
            report["attempted"],
            report["passed"],
            report["status"].as_str().unwrap_or("unknown"),
            report["elapsed_ms"],
        );
        // A truthful unavailable observation is a completed optional probe.
        // Only arguments/clock/report infrastructure errors fail this process.
        Ok(())
    }

    fn observe(report: &mut Value) {
        let client = match HttpClient::new() {
            Ok(client) => client,
            Err(error) => return fail(report, "transport_unavailable", &error),
        };
        let cancel = AtomicBool::new(false);
        let request = BrowseRequest::Video(SAMPLE_POST.into());
        let address = match request.url() {
            Ok(address) => address,
            Err(error) => return fail(report, "invalid_post_request", &error),
        };
        report["stage"] = json!("post");
        report["attempted"] = json!(true);
        report["logical_request_count"] = json!(1);
        let post_started = Instant::now();
        // Use the ordinary Video request/parser directly. Unlike the generic
        // browse helper, this probe has no alternate photo/video-route fetch.
        let post = client.get_bytes(
            &address,
            RequestPolicy::TikTokPage,
            tiktok::MAX_DOCUMENT_BYTES,
            &cancel,
        );
        report["post_latency_ms"] = json!(post_started.elapsed().as_millis());
        let (post_bytes, canonical) = match post {
            Ok(response) => response,
            Err(error) => return fail(report, "post_unavailable", &error),
        };
        report["post_body_bytes"] = json!(post_bytes.len());
        report["post_empty_response"] = json!(post_bytes.is_empty());
        if post_bytes.is_empty() {
            report["status"] = json!("empty_post_response");
            return;
        }
        let page = match tiktok::parse_response(&post_bytes, &canonical, &request) {
            Ok(page) => page,
            Err(error) => return fail(report, "post_unavailable", &error),
        };
        let [video] = page.videos.as_slice() else {
            return fail(
                report,
                "post_identity_unverified",
                &ImportError::Unavailable("Expected exactly one requested post.".into()),
            );
        };
        if video.id != SAMPLE_ID {
            return fail(
                report,
                "post_identity_unverified",
                &ImportError::Unavailable("The returned post identity does not match.".into()),
            );
        }
        let Some(metadata) = page.metadata.get(SAMPLE_ID) else {
            return fail(
                report,
                "post_metadata_unavailable",
                &ImportError::MissingPostData,
            );
        };
        let referrer = match video
            .original_url
            .as_deref()
            .ok_or(ImportError::MissingPostData)
            .and_then(tiktok::validate_tiktok_url)
        {
            Ok(referrer) => referrer,
            Err(error) => return fail(report, "post_identity_unverified", &error),
        };
        let path: Vec<_> = referrer.path_segments().into_iter().flatten().collect();
        if !matches!(path.as_slice(), [handle, "video" | "photo", id]
            if handle.starts_with('@') && handle.len() > 1 && *id == SAMPLE_ID)
        {
            return fail(
                report,
                "post_identity_unverified",
                &ImportError::InvalidInput(
                    "The returned permalink does not match the post.".into(),
                ),
            );
        }
        report["post_identity_verified"] = json!(true);
        report["track_count"] = json!(metadata.caption_tracks.len());
        let Some(track) = metadata.caption_tracks.first() else {
            report["status"] = json!("no_supported_tracks");
            report["stage"] = json!("track_selection");
            return;
        };
        report["stage"] = json!("track_selection");
        if track.post_id != video.id {
            return fail(
                report,
                "invalid_published_track",
                &ImportError::InvalidInput("The selected track belongs to another post.".into()),
            );
        }
        let caption_url = match validate_caption_url(&track.url) {
            Ok(address) => address,
            Err(error) => return fail(report, "invalid_published_track", &error),
        };
        report["published_track_available"] = json!(true);
        report["language"] = json!(track.language);
        report["format"] = json!(match track.format {
            CaptionFormat::WebVtt => "webvtt",
            CaptionFormat::Srt => "srt",
        });
        report["stage"] = json!("caption_download");
        report["caption_request_attempted"] = json!(true);
        report["logical_request_count"] = json!(2);
        let download_started = Instant::now();
        let downloaded = client.get_bytes_with_referrer(
            &caption_url,
            RequestPolicy::TikTokCaptionCdn,
            Some(&referrer),
            MAX_CAPTION_BYTES,
            &cancel,
        );
        report["caption_download_ms"] = json!(download_started.elapsed().as_millis());
        let (bytes, _) = match downloaded {
            Ok(response) => response,
            Err(error) => return fail(report, "caption_unavailable", &error),
        };
        report["body_bytes"] = json!(bytes.len());
        report["empty_response"] = json!(bytes.is_empty());
        if bytes.is_empty() {
            report["status"] = json!("empty_caption_response");
            return;
        }
        report["stage"] = json!("caption_parse");
        let parse_started = Instant::now();
        let parsed = captions::parse(&bytes, track.format);
        report["caption_parse_ms"] = json!(parse_started.elapsed().as_millis());
        let timeline = match parsed {
            Ok(timeline) => timeline,
            Err(error) => {
                report["status"] = json!("unsupported_caption_response");
                report["error"] =
                    json!({"kind":"caption_parse","parser_kind":caption_error(error)});
                return;
            }
        };
        let cues = timeline.cues();
        let duration_ms = cues.iter().map(|cue| cue.end_ms).max().unwrap_or(0);
        report["cue_count"] = json!(timeline.cue_count());
        report["duration_ms"] = json!(duration_ms);
        report["duration_seconds"] = json!(duration_ms as f64 / 1000.0);
        report["first_cue_start_ms"] = json!(cues.first().map(|cue| cue.start_ms));
        report["max_cue_text_bytes"] = json!(cues.iter().map(|cue| cue.text.len()).max());
        report["available"] = json!(!cues.is_empty());
        report["passed"] = report["available"].clone();
        report["status"] = json!(if cues.is_empty() {
            "empty_caption_timeline"
        } else {
            "passed"
        });
        report["stage"] = json!("complete");
    }

    fn fail(report: &mut Value, status: &str, error: &ImportError) {
        let (kind, refusal, http_status) = match error {
            ImportError::AccessDenied { status } => ("access_denied", true, Some(*status)),
            ImportError::RateLimited { .. } => ("rate_limited", true, None),
            ImportError::VerificationRequired => ("verification_required", true, None),
            ImportError::MissingPostData => ("missing_post_data", false, None),
            ImportError::Unavailable(_) => ("unavailable_or_unsupported_response", false, None),
            ImportError::UnexpectedMedia(_) => ("unexpected_media", false, None),
            ImportError::TooLarge => ("size_limit", false, None),
            ImportError::Cancelled => ("cancelled", false, None),
            ImportError::InvalidInput(_) => ("invalid_input", false, None),
            ImportError::Network(_) => ("network", false, None),
            ImportError::Io(_) => ("local_io", false, None),
            ImportError::Json(_) => ("invalid_json", false, None),
        };
        report["status"] = json!(if refusal { "refused" } else { status });
        report["refusal_observed"] = json!(refusal);
        // Never infer HTTP status from text. Only typed refusal values expose
        // it. No error's display string can leak a URL, token or caption text.
        report["error"] = json!({"kind":kind,"http_status":http_status});
    }

    fn caption_error(error: CaptionError) -> &'static str {
        match error {
            CaptionError::TooLarge => "size_limit",
            CaptionError::InvalidUtf8 => "invalid_utf8",
            CaptionError::InvalidHeader => "invalid_header",
            CaptionError::InvalidTiming => "invalid_timing",
            CaptionError::TooManyCues => "cue_count_limit",
            CaptionError::CueTooLong => "cue_text_limit",
            CaptionError::Empty => "no_supported_cues",
        }
    }
}
