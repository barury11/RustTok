//! Real public-photo transport + native WIC decoder probe (Windows only).
//! Usage: cargo run --release --example photo_probe -- report.json [post-url]
//! This does not claim UI navigation or audio playback; the app smoke checks UI.

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("photo_probe requires Windows (native WinHTTP and WIC).");
    std::process::ExitCode::from(2)
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    match probe::run() {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => std::process::ExitCode::FAILURE,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(windows)]
mod probe {
    use rusttok::{
        network::{self, HttpClient, RequestPolicy},
        renderer::photos::{MAX_PHOTO_BYTES, PhotoDecoder},
        tiktok::{self, BrowseRequest, MediaSource},
    };
    use serde_json::{Value, json};
    use std::{
        path::PathBuf,
        sync::atomic::AtomicBool,
        time::{Instant, SystemTime, UNIX_EPOCH},
    };

    const DEFAULT_POST: &str = "https://www.tiktok.com/@chillezy/photo/7240568259186019630";

    pub fn run() -> Result<bool, String> {
        let mut arguments = std::env::args_os().skip(1);
        let output = arguments.next().map(PathBuf::from).ok_or(usage())?;
        let post = arguments
            .next()
            .map(|value| value.into_string().map_err(|_| usage()))
            .transpose()?
            .unwrap_or_else(|| DEFAULT_POST.into());
        if arguments.next().is_some() {
            return Err(usage().into());
        }
        let started = Instant::now();
        let started_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "System clock predates the Unix epoch.")?
            .as_millis();
        let observation = observe(&post)
            .unwrap_or_else(|error| json!({"passed":false,"status":"failed","error":error}));
        let passed = observation["passed"] == true;
        let report = json!({
            "schema_version":1,
            "mode":"native_public_photo_probe",
            "platform":"windows",
            "source":"live_public_tiktok",
            "sample_post":post,
            "started_unix_ms":started_unix_ms,
            "elapsed_ms":started.elapsed().as_millis(),
            "passed":passed,
            "session":"single_native_guest_session",
            "browser_used":false,
            "account_actions_performed":false,
            "native_decode_verified":passed,
            "user_interface_verified":false,
            "carousel_navigation_verified":false,
            "audio_playback_verified":false,
            "observation":observation
        });
        if let Some(parent) = output.parent().filter(|path| !path.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|_| "Could not create report directory.")?;
        }
        let bytes = serde_json::to_vec_pretty(&report)
            .map_err(|_| "Could not serialize photo probe report.")?;
        std::fs::write(output, bytes).map_err(|_| "Could not save photo probe report.")?;
        println!(
            "Public native photo probe: passed={passed}, elapsed={} ms.",
            started.elapsed().as_millis()
        );
        Ok(passed)
    }

    fn usage() -> &'static str {
        "Usage: photo_probe <report.json> [public-photo-post-url]"
    }

    fn observe(post: &str) -> Result<Value, String> {
        let client = HttpClient::new().map_err(|error| error.to_string())?;
        let decoder = PhotoDecoder::new().map_err(|error| error.to_string())?;
        let cancel = AtomicBool::new(false);
        let result = network::browse(&client, &BrowseRequest::Video(post.into()), &cancel)
            .map_err(|error| error.to_string())?;
        let video = result.videos.first().ok_or("No photo post returned.")?;
        let MediaSource::Photos(original) = &video.source else {
            return Err("The returned post is not a native photo carousel.".into());
        };
        let photo = result
            .metadata
            .get(&video.id)
            .and_then(|metadata| metadata.photo.as_ref())
            .ok_or("No photo metadata returned.")?;
        let referrer = tiktok::validate_tiktok_url(original).map_err(|error| error.to_string())?;
        let mut images = Vec::new();
        // Two different real images are enough to exercise sequential native
        // decode without downloading an entire public carousel for a CI probe.
        for (index, photo_image) in photo.images.iter().take(2).enumerate() {
            let started = Instant::now();
            let mut attempts = Vec::new();
            let mut decoded = None;
            for candidate in &photo_image.urls {
                let address =
                    tiktok::validate_media_url(candidate).map_err(|error| error.to_string())?;
                let downloaded = client.get_bytes_with_referrer(
                    &address,
                    RequestPolicy::PublicHttps,
                    Some(&referrer),
                    MAX_PHOTO_BYTES,
                    &cancel,
                );
                match downloaded {
                    Ok((bytes, final_address)) => match decoder.decode(&bytes) {
                        Ok(frame) => {
                            // Non-cryptographic pixel identity for comparing the
                            // two actual decoded images, not a content signature.
                            let fingerprint = frame
                                .pixels
                                .iter()
                                .fold(0xcbf29ce484222325_u64, |hash, byte| {
                                    (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
                                });
                            decoded = Some(json!({
                                "index":index,
                                "passed":true,
                                "host":final_address.host_str(),
                                "encoded_bytes":bytes.len(),
                                "width":frame.width,
                                "height":frame.height,
                                "stride":frame.stride,
                                "pixel_bytes":frame.pixels.len(),
                                "pixel_fingerprint":format!("{fingerprint:016x}"),
                                "pixel_format":"32bppPBGRA",
                                "latency_ms":started.elapsed().as_millis(),
                                "attempts_before_success":attempts,
                            }));
                            break;
                        }
                        Err(error) => attempts.push(json!({
                            "host":final_address.host_str(),
                            "stage":"native_decode",
                            "error":error.to_string(),
                        })),
                    },
                    Err(error) => {
                        if matches!(
                            error,
                            tiktok::ImportError::RateLimited { .. }
                                | tiktok::ImportError::AccessDenied { .. }
                                | tiktok::ImportError::VerificationRequired
                                | tiktok::ImportError::UnexpectedMedia(_)
                                | tiktok::ImportError::Cancelled
                        ) {
                            return Err(error.to_string());
                        }
                        attempts.push(json!({
                            "host":address.host_str(),
                            "stage":"download",
                            "error":error.to_string(),
                        }));
                    }
                }
            }
            images.push(decoded.unwrap_or_else(|| {
                json!({"index":index,"passed":false,"attempts":attempts,
                       "latency_ms":started.elapsed().as_millis()})
            }));
        }
        let passed = !images.is_empty() && images.iter().all(|image| image["passed"] == true);
        Ok(json!({
            "passed":passed,
            "status":if passed { "passed" } else { "incomplete" },
            "post_id":video.id,
            "photo_count":photo.images.len(),
            "decoded_images":images,
            "music_url_present":photo.music.as_ref().is_some_and(|music| music.url.is_some()),
            "music_duration_seconds":photo.music.as_ref().and_then(|music| music.duration_seconds),
        }))
    }
}
