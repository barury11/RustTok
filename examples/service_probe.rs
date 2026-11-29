//! Live public-service probe, separate from deterministic tests and playback.
//! Usage: cargo run --release --example service_probe -- report.json
//! All requests share the application's native, in-memory guest HTTP session.

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("service_probe requires Windows (native WinHTTP transport).");
    std::process::ExitCode::from(2)
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    match probe::run() {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => std::process::ExitCode::FAILURE,
        Err(message) => {
            eprintln!("{message}");
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(windows)]
mod probe {
    use rusttok::{
        network::{self, HttpClient},
        tiktok::{BrowseRequest, BrowseResult, ImportError, MediaSource},
    };
    use serde_json::{Value, json};
    use std::{
        collections::BTreeSet,
        path::PathBuf,
        sync::atomic::AtomicBool,
        time::{Instant, SystemTime, UNIX_EPOCH},
    };

    const SAMPLE_VIDEO: &str = "6718335390845095173";

    pub fn run() -> Result<bool, String> {
        let mut arguments = std::env::args_os().skip(1);
        let output = arguments
            .next()
            .map(PathBuf::from)
            .ok_or("Usage: service_probe <report.json>")?;
        if arguments.next().is_some() {
            return Err("Usage: service_probe <report.json>".into());
        }
        let started = Instant::now();
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "System clock predates the Unix epoch.")?
            .as_millis();
        let cancel = AtomicBool::new(false);
        let mut observations = Vec::new();
        match HttpClient::new() {
            Ok(client) => {
                let (report, _) = observe(
                    &client,
                    &cancel,
                    "discover",
                    true,
                    &BrowseRequest::Discover,
                    videos_valid,
                );
                observations.push(report);

                let request = BrowseRequest::Profile("tiktok".into());
                let (report, _) =
                    observe(&client, &cancel, "profile", true, &request, |result| {
                        videos_valid(result)
                            && result.profile.as_ref().is_some_and(|profile| {
                                profile.handle.eq_ignore_ascii_case("tiktok")
                            })
                            && result.metadata.values().all(|metadata| {
                                metadata.author_handle.eq_ignore_ascii_case("tiktok")
                            })
                    });
                observations.push(report);

                let request = BrowseRequest::Comments {
                    video_id: SAMPLE_VIDEO.into(),
                };
                let (report, first_comments) =
                    observe(&client, &cancel, "comments", true, &request, |result| {
                        !result.comments.is_empty()
                            && result.comments.iter().all(|comment| !comment.id.is_empty())
                    });
                observations.push(report);

                // Never manufacture a pagination cursor. A missing next page
                // is reported as untested, not silently counted as a pass.
                match first_comments
                    .as_ref()
                    .filter(|result| result.has_more == Some(true))
                    .and_then(|result| result.cursor.as_ref().map(|cursor| (result, cursor)))
                {
                    Some((first, cursor)) => {
                        let previous: BTreeSet<_> = first
                            .comments
                            .iter()
                            .map(|comment| comment.id.as_str())
                            .collect();
                        let request = BrowseRequest::MoreComments {
                            video_id: SAMPLE_VIDEO.into(),
                            cursor: cursor.clone(),
                        };
                        let (mut report, page) = observe(
                            &client,
                            &cancel,
                            "more_comments",
                            true,
                            &request,
                            |result| {
                                result.cursor.as_deref().is_some_and(|next| next != cursor)
                                    && result
                                        .comments
                                        .iter()
                                        .any(|comment| !previous.contains(comment.id.as_str()))
                            },
                        );
                        if let Some(page) = page {
                            report["new_comment_ids"] = json!(
                                page.comments
                                    .iter()
                                    .filter(|comment| !previous.contains(comment.id.as_str()))
                                    .count()
                            );
                            report["cursor_changed"] =
                                json!(page.cursor.as_deref() != Some(cursor.as_str()));
                        }
                        observations.push(report);
                    }
                    None => observations.push(json!({
                        "feature":"more_comments", "critical":true, "attempted":false,
                        "passed":false, "status":"not_tested", "latency_ms":0,
                        "reason":"The first response did not provide an available next-page cursor."
                    })),
                }

                let request = BrowseRequest::Search("rust".into());
                let (mut report, _) =
                    observe(&client, &cancel, "search", false, &request, videos_valid);
                report["expected_unavailable"] = json!(true);
                report["observation_accepted"] =
                    json!(report["status"] == "unavailable" || report["passed"] == true);
                // An expected service restriction is still passed=false for
                // that feature. It does not fail the unrelated critical reads.
                observations.push(report);
            }
            Err(error) => {
                let error = error_summary(&error);
                for feature in ["discover", "profile", "comments", "more_comments", "search"] {
                    observations.push(json!({
                        "feature":feature, "critical":feature != "search", "attempted":false,
                        "passed":false, "status":"not_tested", "latency_ms":0,
                        "error":error,
                    }));
                }
            }
        }
        let passed = observations
            .iter()
            .filter(|result| result["critical"] == true)
            .all(|result| result["passed"] == true);
        let report = json!({
            "schema_version":1,
            "mode":"native_public_service_probe",
            "platform":"windows",
            "started_unix_ms":timestamp,
            "elapsed_ms":started.elapsed().as_millis(),
            "passed":passed,
            "session":"single_native_guest_session",
            "browser_used":false,
            "account_actions_performed":false,
            "account_features_verified":false,
            "media_playback_verified":false,
            "sample_video_id":SAMPLE_VIDEO,
            "results":observations,
        });
        if let Some(parent) = output
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|_| "Could not create report directory.")?;
        }
        let bytes = serde_json::to_vec_pretty(&report)
            .map_err(|_| "Could not serialize service report.")?;
        std::fs::write(output, bytes).map_err(|_| "Could not write service report.")?;
        println!(
            "Public native service probe: critical reads passed={passed}; elapsed={} ms.",
            started.elapsed().as_millis()
        );
        Ok(passed)
    }

    fn observe(
        client: &HttpClient,
        cancel: &AtomicBool,
        feature: &str,
        critical: bool,
        request: &BrowseRequest,
        validate: impl FnOnce(&BrowseResult) -> bool,
    ) -> (Value, Option<BrowseResult>) {
        let start = Instant::now();
        let outcome = network::browse(client, request, cancel);
        let elapsed = start.elapsed().as_millis();
        let requested_cursor = match request {
            BrowseRequest::Comments { .. } => Some("0"),
            BrowseRequest::MoreComments { cursor, .. } => Some(cursor.as_str()),
            _ => None,
        };
        match outcome {
            Ok(result) => {
                let passed = validate(&result);
                let report = json!({
                    "feature":feature, "critical":critical, "attempted":true,
                    "status":if passed { "passed" } else { "incomplete" },
                    "passed":passed, "latency_ms":elapsed,
                    "parsed":true,
                    "video_count":result.videos.len(),
                    "metadata_count":result.metadata.len(),
                    "comment_count":result.comments.len(),
                    "profile_present":result.profile.is_some(),
                    "real_nonempty":!result.videos.is_empty() || !result.comments.is_empty(),
                    "video_ids_match_metadata":result.videos.iter().all(|video| result.metadata.contains_key(&video.id)),
                    "comment_video_binding_validated":matches!(request, BrowseRequest::Comments { .. } | BrowseRequest::MoreComments { .. }),
                    "cursor_requested":requested_cursor,
                    "cursor":result.cursor,
                    "has_more":result.has_more,
                    "candidate_counts":result.videos.iter().map(|video| result.metadata.get(&video.id)
                        .map_or(0, |metadata| metadata.media_candidates.len())).collect::<Vec<_>>(),
                });
                println!(
                    "{feature}: passed={passed}, videos={}, comments={}, elapsed={elapsed} ms.",
                    result.videos.len(),
                    result.comments.len()
                );
                (report, Some(result))
            }
            Err(error) => {
                let status = if matches!(
                    error,
                    ImportError::Unavailable(_) | ImportError::MissingPostData
                ) {
                    "unavailable"
                } else {
                    "failed"
                };
                println!("{feature}: {status}; elapsed={elapsed} ms.");
                (
                    json!({
                        "feature":feature, "critical":critical, "attempted":true,
                        "status":status, "passed":false, "parsed":false,
                        "latency_ms":elapsed, "cursor_requested":requested_cursor,
                        "error":error_summary(&error),
                    }),
                    None,
                )
            }
        }
    }

    fn videos_valid(result: &BrowseResult) -> bool {
        !result.videos.is_empty()
            && result.videos.iter().all(|video| {
                let Some(metadata) = result.metadata.get(&video.id) else {
                    return false;
                };
                video.original_url.is_some()
                    && match &video.source {
                        MediaSource::Https(source) => metadata.media_candidates.contains(source),
                        MediaSource::Photos(_) => metadata
                            .photo
                            .as_ref()
                            .is_some_and(|post| !post.images.is_empty()),
                        MediaSource::Local(_) => false,
                    }
            })
    }

    // Never serialize response bodies, captions, comments, headers, signed
    // media URLs or cookies. Only static categories and numeric JSON locations
    // are included, including when a transport or parsing operation fails.
    fn error_summary(error: &ImportError) -> Value {
        match error {
            ImportError::InvalidInput(_) => json!({"kind":"invalid_input"}),
            ImportError::Unavailable(_) => json!({"kind":"unavailable_or_unsupported_response"}),
            ImportError::MissingPostData => json!({"kind":"missing_public_post_data"}),
            ImportError::RateLimited { retry_at_unix } => {
                json!({"kind":"rate_limited","retry_at_unix":retry_at_unix})
            }
            ImportError::TooLarge => json!({"kind":"response_size_limit"}),
            ImportError::Cancelled => json!({"kind":"cancelled"}),
            ImportError::Network(_) => json!({"kind":"network_or_http_status"}),
            ImportError::Io(_) => json!({"kind":"io"}),
            ImportError::Json(error) => {
                json!({"kind":"invalid_json","line":error.line(),"column":error.column()})
            }
        }
    }
}
