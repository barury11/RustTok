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

                // At most two normal pages of ONE actual public thread. A
                // second page is conditional on a successful first page and
                // its real advancing cursor; it is never an error retry.
                let limited = observations.iter().any(|entry| {
                    entry.pointer("/error/kind").and_then(Value::as_str) == Some("rate_limited")
                });
                let parent = first_comments.as_ref().and_then(|page| {
                    page.comments
                        .iter()
                        .filter(|comment| {
                            comment.parent_id.is_none()
                                && (comment.reply_count.is_some_and(|count| count > 0)
                                    || !comment.embedded_replies.is_empty())
                        })
                        .max_by(|left, right| {
                            left.reply_count
                                .unwrap_or(0)
                                .cmp(&right.reply_count.unwrap_or(0))
                                .then_with(|| right.id.cmp(&left.id))
                        })
                });
                if !limited && let Some(parent) = parent {
                    let request = BrowseRequest::Replies {
                        video_id: SAMPLE_VIDEO.into(),
                        parent_id: parent.id.clone(),
                        cursor: "0".into(),
                    };
                    let (mut report, first_replies) =
                        observe(&client, &cancel, "replies", false, &request, |page| {
                            !page.comments.is_empty()
                                && page.reply_parent_id.as_deref() == Some(parent.id.as_str())
                                && page.comments.iter().all(|reply| {
                                    reply.parent_id.as_deref() == Some(parent.id.as_str())
                                        && reply.id != parent.id
                                })
                        });
                    report["parent_from_current_comments"] = json!(true);
                    report["reply_parent_id"] = json!(parent.id);
                    report["reply_video_id"] = json!(SAMPLE_VIDEO);
                    report["parent_reply_count"] = json!(parent.reply_count);
                    report["embedded_reply_count_before"] = json!(parent.embedded_replies.len());
                    report["maximum_requests"] = json!(2);
                    report["request_index"] = json!(1);
                    report["reply_pagination_verified"] = json!(false);

                    let mut more_report = reply_not_tested(
                        "more_replies",
                        "The first reply page did not establish a nonempty thread and an available next-page cursor.",
                    );
                    let next = first_replies
                        .as_ref()
                        .filter(|page| report["passed"] == true && page.has_more == Some(true))
                        .and_then(|page| page.cursor.as_deref().map(|cursor| (page, cursor)))
                        .filter(|(_, cursor)| cursor.parse::<u64>().is_ok_and(|value| value > 0));
                    if let Some((first, cursor)) = next {
                        let previous: BTreeSet<_> = first
                            .comments
                            .iter()
                            .map(|reply| reply.id.as_str())
                            .collect();
                        let request = BrowseRequest::Replies {
                            video_id: SAMPLE_VIDEO.into(),
                            parent_id: parent.id.clone(),
                            cursor: cursor.into(),
                        };
                        let (mut observed, second) =
                            observe(&client, &cancel, "more_replies", false, &request, |page| {
                                !page.comments.is_empty()
                                    && page.reply_parent_id.as_deref() == Some(parent.id.as_str())
                                    && page.comments.iter().all(|reply| {
                                        reply.parent_id.as_deref() == Some(parent.id.as_str())
                                            && reply.id != parent.id
                                    })
                                    && page
                                        .comments
                                        .iter()
                                        .any(|reply| !previous.contains(reply.id.as_str()))
                            });
                        observed["parent_from_current_comments"] = json!(true);
                        observed["reply_parent_id"] = json!(parent.id);
                        observed["reply_video_id"] = json!(SAMPLE_VIDEO);
                        observed["first_page_reply_count"] = json!(first.comments.len());
                        observed["maximum_requests"] = json!(2);
                        observed["request_index"] = json!(2);
                        if let Some(second) = second {
                            observed["new_reply_ids"] = json!(
                                second
                                    .comments
                                    .iter()
                                    .filter(|reply| !previous.contains(reply.id.as_str()))
                                    .count()
                            );
                            observed["cursor_changed"] =
                                json!(second.cursor.as_deref() != Some(cursor));
                        }
                        let verified = observed["passed"] == true;
                        observed["reply_pagination_verified"] = json!(verified);
                        report["reply_pagination_verified"] = json!(verified);
                        more_report = observed;
                    }
                    observations.push(report);
                    observations.push(more_report);
                } else {
                    let reason = if limited {
                        "A previous request was rate limited; no reply request was sent."
                    } else {
                        "No parent with replies was returned by the current public comment page."
                    };
                    observations.push(reply_not_tested("replies", reason));
                    observations.push(reply_not_tested(
                        "more_replies",
                        "The first reply page was not requested.",
                    ));
                }
            }
            Err(error) => {
                let error = error_summary(&error);
                for feature in [
                    "discover",
                    "profile",
                    "comments",
                    "more_comments",
                    "search",
                    "replies",
                    "more_replies",
                ] {
                    observations.push(json!({
                        "feature":feature, "critical":!matches!(feature, "search" | "replies" | "more_replies"), "attempted":false,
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

    fn reply_not_tested(feature: &str, reason: &str) -> Value {
        json!({
            "feature":feature, "critical":false, "attempted":false,
            "passed":false, "parsed":false, "status":"not_tested", "latency_ms":0,
            "maximum_requests":2, "reply_pagination_verified":false, "reason":reason,
        })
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
            BrowseRequest::Replies { cursor, .. } => Some(cursor.as_str()),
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
                    "comment_video_binding_validated":matches!(request, BrowseRequest::Comments { .. } | BrowseRequest::MoreComments { .. } | BrowseRequest::Replies { .. }),
                    "comment_thread_binding_validated":match request {
                        BrowseRequest::Replies { parent_id, .. } => result.reply_parent_id.as_ref() == Some(parent_id)
                            && result.comments.iter().all(|comment| comment.parent_id.as_ref() == Some(parent_id)),
                        _ => false,
                    },
                    "embedded_reply_count":result.comments.iter().map(|comment| comment.embedded_replies.len()).sum::<usize>(),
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
                    ImportError::Unavailable(_)
                        | ImportError::MissingPostData
                        | ImportError::AccessDenied { .. }
                        | ImportError::VerificationRequired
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
            ImportError::UnexpectedMedia(_) => json!({"kind":"unexpected_media_response"}),
            ImportError::MissingPostData => json!({"kind":"missing_public_post_data"}),
            ImportError::AccessDenied { status } => {
                json!({"kind":"access_denied","http_status":status})
            }
            ImportError::VerificationRequired => json!({"kind":"verification_required"}),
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
