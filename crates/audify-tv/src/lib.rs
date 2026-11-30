use audify_core::{StreamVariant, Track, TrackId, rank_stream_variants};
use audify_playback::{AudioEngine, PreparedAudio};
use audify_runtime::AppRuntime;
use audify_storage::{AudifyDatabase, Playlist};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
#[cfg(target_os = "android")]
use std::fs::File;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "android")]
mod android_media;

#[cfg(target_os = "android")]
type PlatformApp = slint::android::AndroidApp;
#[cfg(not(target_os = "android"))]
type PlatformApp = ();

slint::include_modules!();

fn to_row(track: &Track) -> TvTrackRow {
    TvTrackRow {
        id: track.id.0.clone().into(),
        title: track.title.clone().into(),
        artist: track.artist.clone().into(),
        album: track.album.clone().unwrap_or_default().into(),
    }
}

fn rows(tracks: &[Track]) -> ModelRc<TvTrackRow> {
    ModelRc::new(VecModel::from(
        tracks.iter().map(to_row).collect::<Vec<_>>(),
    ))
}

fn collection_rows(tracks: &[Track], artists: bool) -> Vec<TvCollectionRow> {
    use std::collections::BTreeMap;

    if artists {
        let mut groups = BTreeMap::<String, (String, usize)>::new();
        for track in tracks {
            let name = track.artist.trim();
            if name.is_empty() {
                continue;
            }
            let entry = groups
                .entry(name.to_lowercase())
                .or_insert_with(|| (name.to_owned(), 0));
            entry.1 += 1;
        }
        return groups
            .into_values()
            .map(|(name, count)| TvCollectionRow {
                id: name.clone().into(),
                title: name.into(),
                subtitle: "Artist".into(),
                count: format!("{count} tracks").into(),
            })
            .collect();
    }

    let mut groups = BTreeMap::<(String, String), (String, String, usize)>::new();
    for track in tracks {
        let album = track.album.as_deref().unwrap_or_default().trim();
        let artist = track.artist.trim();
        if album.is_empty() {
            continue;
        }
        let entry = groups
            .entry((album.to_lowercase(), artist.to_lowercase()))
            .or_insert_with(|| (album.to_owned(), artist.to_owned(), 0));
        entry.2 += 1;
    }
    groups
        .into_values()
        .map(|(album, artist, count)| TvCollectionRow {
            id: album.clone().into(),
            title: album.into(),
            subtitle: artist.into(),
            count: format!("{count} tracks").into(),
        })
        .collect()
}

fn playlist_tracks(library: &[Track], playlist: &Playlist) -> Vec<Track> {
    playlist
        .track_ids
        .iter()
        .filter_map(|id| library.iter().find(|track| &track.id == id).cloned())
        .collect()
}

fn format_tv_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

fn format_tv_time(milliseconds: u64) -> String {
    let seconds = milliseconds / 1000;
    let minutes = seconds / 60;
    let seconds = seconds % 60;
    if minutes >= 60 {
        format!("{}:{:02}:{:02}", minutes / 60, minutes % 60, seconds)
    } else {
        format!("{}:{:02}", minutes, seconds)
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn stream_extension(mime_type: &str) -> &'static str {
    match mime_type.split(';').next().unwrap_or(mime_type).trim() {
        "audio/mpeg" => "mp3",
        "audio/aac" | "audio/mp4a-latm" => "aac",
        "audio/mp4" => "m4a",
        "audio/webm" => "webm",
        "audio/ogg" => "ogg",
        "audio/flac" => "flac",
        "audio/wav" | "audio/wave" => "wav",
        _ => "audio",
    }
}

fn sync_tv(window: &TvWindow, app: &AppRuntime) {
    if let Ok(state) = app.view_state() {
        window.set_library_items(rows(&state.library));
        window.set_favorite_items(rows(&state.favorites));
        let history = state
            .history
            .iter()
            .map(|(track, _)| track.clone())
            .collect::<Vec<_>>();
        window.set_history_items(rows(&history));
        window.set_playlist_items(ModelRc::new(VecModel::from(
            state
                .playlists
                .iter()
                .map(|playlist| TvPlaylistRow {
                    id: playlist.id.to_string().into(),
                    title: playlist.name.clone().into(),
                    count: format!("{} tracks", playlist.track_ids.len()).into(),
                })
                .collect::<Vec<_>>(),
        )));
        let downloads = state
            .downloads
            .iter()
            .filter(|download| download.state == "completed")
            .filter_map(|download| {
                let track = state
                    .library
                    .iter()
                    .find(|track| track.id == download.track_id)?;
                Some(TvDownloadRow {
                    id: download.track_id.0.clone().into(),
                    title: track.title.clone().into(),
                    artist: track.artist.clone().into(),
                    size: format_tv_bytes(download.bytes_downloaded).into(),
                })
            })
            .collect::<Vec<_>>();
        window.set_download_items(ModelRc::new(VecModel::from(downloads)));
        window.set_artist_items(ModelRc::new(VecModel::from(collection_rows(
            &state.library,
            true,
        ))));
        window.set_album_items(ModelRc::new(VecModel::from(collection_rows(
            &state.library,
            false,
        ))));
        window.set_current_title(state.current_track.as_ref().map_or_else(
            || SharedString::from("Nothing playing"),
            |track| track.title.clone().into(),
        ));
        window.set_current_artist(state.current_track.as_ref().map_or_else(
            || SharedString::from("Choose music from your library or search"),
            |track| track.artist.clone().into(),
        ));
        window.set_playing(state.is_playing);
        window.set_playback_position_ms(state.position_ms as f32);
        let duration_ms = state
            .current_track
            .as_ref()
            .and_then(|track| track.duration_ms)
            .unwrap_or_default();
        window.set_playback_duration_ms(duration_ms as f32);
        window.set_playback_time_label(
            format!(
                "{} / {}",
                format_tv_time(state.position_ms),
                format_tv_time(duration_ms)
            )
            .into(),
        );
        let queue = state
            .queue
            .iter()
            .map(|entry| TvQueueRow {
                id: entry.occurrence_id.to_string().into(),
                title: entry.track.title.clone().into(),
                artist: entry.track.artist.clone().into(),
                current: Some(entry.occurrence_id) == state.current_occurrence_id,
            })
            .collect::<Vec<_>>();
        window.set_queue_items(ModelRc::new(VecModel::from(queue)));
        window.set_output_volume(app.playback_volume());
    }
}

fn sync_tv_playback(window: &TvWindow, app: &AppRuntime) {
    let playback = app.playback();
    let Some(track) = playback.current_track() else {
        return;
    };
    let position_ms = playback.elapsed().as_millis().min(u64::MAX as u128) as u64;
    let duration_ms = track.duration_ms.unwrap_or_default();
    window.set_current_title(track.title.clone().into());
    window.set_current_artist(track.artist.clone().into());
    window.set_playing(playback.is_playing());
    window.set_playback_position_ms(position_ms as f32);
    window.set_playback_duration_ms(duration_ms as f32);
    window.set_playback_time_label(
        format!(
            "{} / {}",
            format_tv_time(position_ms),
            format_tv_time(duration_ms)
        )
        .into(),
    );
}

fn run_tv(
    database: Option<AudifyDatabase>,
    platform_app: Option<PlatformApp>,
    cache_directory: PathBuf,
) -> Result<(), slint::PlatformError> {
    let window = TvWindow::new()?;
    let database = database
        .unwrap_or_else(|| AudifyDatabase::in_memory().expect("TV preview database failed"));
    let runtime = Rc::new(RefCell::new(
        AppRuntime::new(database).expect("TV Rust runtime initialization failed"),
    ));
    let provider_tracks = Rc::new(RefCell::new(Vec::<Track>::new()));
    sync_tv(&window, &runtime.borrow());
    schedule_tv_playback_clock(window.as_weak(), Rc::clone(&runtime));

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_section_selected(move |section| {
        if let Some(window) = weak.upgrade() {
            window.set_section(section);
            sync_tv(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_collection_selected(move |name, artist, is_artist| {
        let tracks = app.borrow().view_state().map(|state| {
            state
                .library
                .into_iter()
                .filter(|track| {
                    if is_artist {
                        track.artist.eq_ignore_ascii_case(name.as_str())
                    } else {
                        track.album.as_deref().is_some_and(|album| {
                            album.eq_ignore_ascii_case(name.as_str())
                                && track.artist.eq_ignore_ascii_case(artist.as_str())
                        })
                    }
                })
                .collect::<Vec<_>>()
        });
        if let Some(window) = weak.upgrade() {
            match tracks {
                Ok(tracks) => {
                    window.set_collection_title(name.clone());
                    window.set_collection_track_items(rows(&tracks));
                    window.set_section("CollectionDetail".into());
                    window.set_status(format!("{} tracks", tracks.len()).into());
                }
                Err(error) => {
                    window.set_status(format!("Could not open collection: {error:?}").into())
                }
            }
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_playlist_selected(move |playlist_id| {
        let result = playlist_id
            .parse::<i64>()
            .map_err(|_| "Invalid playlist identifier".to_owned())
            .and_then(|playlist_id| {
                app.borrow()
                    .view_state()
                    .map_err(|error| format!("Could not load playlists: {error:?}"))
                    .and_then(|state| {
                        let playlist = state
                            .playlists
                            .iter()
                            .find(|playlist| playlist.id == playlist_id)
                            .ok_or_else(|| "Playlist no longer exists".to_owned())?;
                        Ok((
                            playlist.name.clone(),
                            playlist_tracks(&state.library, playlist),
                        ))
                    })
            });
        if let Some(window) = weak.upgrade() {
            match result {
                Ok((name, tracks)) => {
                    window.set_collection_title(name.into());
                    window.set_collection_track_items(rows(&tracks));
                    window.set_section("CollectionDetail".into());
                    window.set_status(format!("{} tracks", tracks.len()).into());
                }
                Err(error) => window.set_status(error.into()),
            }
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_download_selected(move |track_id| {
        let mut app = app.borrow_mut();
        let result = app.play_downloaded_track(&TrackId(track_id.to_string()));
        if let Some(window) = weak.upgrade() {
            match result {
                Ok(_) => window.set_status("Playing downloaded track".into()),
                Err(error) => {
                    window.set_status(format!("Offline playback failed: {error:?}").into())
                }
            }
            sync_tv(&window, &app);
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_queue_item_selected(move |occurrence_id| {
        let result = occurrence_id
            .parse::<u64>()
            .map_err(|_| "Invalid queue occurrence".to_owned())
            .and_then(|occurrence_id| {
                app.borrow_mut()
                    .play_queue_occurrence(occurrence_id)
                    .map_err(|error| format!("Queue playback failed: {error:?}"))
            });
        if let Some(window) = weak.upgrade() {
            if let Err(error) = result {
                window.set_status(error.into());
            }
            sync_tv(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_queue_item_removed(move |occurrence_id| {
        let result = occurrence_id
            .parse::<u64>()
            .map_err(|_| "Invalid queue occurrence".to_owned())
            .and_then(|occurrence_id| {
                app.borrow_mut()
                    .remove_queue_occurrence(occurrence_id)
                    .map_err(|error| format!("Queue removal failed: {error:?}"))
            });
        if let Some(window) = weak.upgrade() {
            match result {
                Ok(true) => window.set_status("Queue item removed".into()),
                Ok(false) => window.set_status("Queue item no longer exists".into()),
                Err(error) => window.set_status(error.into()),
            }
            sync_tv(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_volume_adjusted(move |delta| {
        let mut app = app.borrow_mut();
        let volume = (app.playback_volume() + delta).clamp(0.0, 1.0);
        app.set_playback_volume(volume);
        if let Some(window) = weak.upgrade() {
            sync_tv(&window, &app);
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_search_submitted(move |query| {
        let result = app.borrow().search_library(query.as_str());
        if let Some(window) = weak.upgrade() {
            match result {
                Ok(tracks) => {
                    window.set_search_items(rows(&tracks));
                    window.set_status(format!("{} local matches", tracks.len()).into());
                }
                Err(error) => window.set_status(format!("Library search failed: {error:?}").into()),
            }
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    let provider_tracks_for_search = Rc::clone(&provider_tracks);
    window.on_provider_search(move |provider, query| {
        if query.trim().is_empty() {
            if let Some(window) = weak.upgrade() {
                window.set_provider_items(rows(&[]));
                window.set_status("Enter a track, artist or album first.".into());
            }
            return;
        }
        let provider = provider.to_string();
        let query = query.to_string();
        let manager = app.borrow().providers().clone();
        let (sender, receiver) = mpsc::channel();
        let provider_for_worker = provider.clone();
        std::thread::spawn(move || {
            let result = manager
                .search_blocking(&provider_for_worker, &query)
                .map_err(|error| format!("{provider_for_worker} search failed: {error:?}"));
            let _ = sender.send(result);
        });
        if let Some(window) = weak.upgrade() {
            window.set_provider_items(rows(&[]));
            window.set_status(format!("Searching {provider}…").into());
        }
        poll_provider_search(
            weak.clone(),
            receiver,
            Rc::clone(&app),
            Rc::clone(&provider_tracks_for_search),
            provider,
        );
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    let cache = cache_directory.clone();
    let results = Rc::clone(&provider_tracks);
    window.on_provider_track_selected(move |track_id| {
        let track = results
            .borrow()
            .iter()
            .find(|track| track.id.0 == track_id.as_str())
            .cloned();
        let Some(track) = track else {
            if let Some(window) = weak.upgrade() {
                window.set_status(
                    "Search again; that provider result is no longer available.".into(),
                );
            }
            return;
        };
        let manager = app.borrow().providers().clone();
        let (sender, receiver) = mpsc::channel();
        let worker_track = track.clone();
        let worker_cache = cache.clone();
        std::thread::spawn(move || {
            let result = manager
                .download_track_blocking(&worker_track, worker_cache)
                .map(|path| (worker_track, path))
                .map_err(|error| format!("Provider playback preparation failed: {error:?}"));
            let _ = sender.send(result);
        });
        if let Some(window) = weak.upgrade() {
            window.set_status(format!("Resolving and caching {}…", track.title).into());
        }
        poll_provider_download(weak.clone(), receiver, Rc::clone(&app));
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    let results = Rc::clone(&provider_tracks);
    window.on_provider_stream_selected(move |track_id| {
        let track = results
            .borrow()
            .iter()
            .find(|track| track.id.0 == track_id.as_str())
            .cloned();
        let Some(track) = track else {
            if let Some(window) = weak.upgrade() {
                window.set_status(
                    "Search again; that provider result is no longer available.".into(),
                );
            }
            return;
        };
        let manager = app.borrow().providers().clone();
        let worker_track = track.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = manager
                .resolve_stream_blocking(&worker_track)
                .map_err(|error| format!("Stream resolution failed: {error:?}"))
                .and_then(|variants| {
                    let candidates = rank_stream_variants(variants, now_ms());
                    if candidates.is_empty() {
                        return Err("No safe, unexpired provider stream was returned.".to_owned());
                    }
                    let mut failures = Vec::new();
                    for variant in candidates {
                        let mime = variant.mime_type.as_deref().unwrap_or("audio/mp4");
                        let hint = format!("stream.{}", stream_extension(mime));
                        match AudioEngine::prepare_url(&variant.url, hint) {
                            Ok(prepared) => return Ok((worker_track, variant, prepared)),
                            Err(error) => failures.push(format!("{}: {error:?}", variant.url)),
                        }
                    }
                    Err(format!(
                        "All stream renditions failed preparation: {}",
                        failures.join("; ")
                    ))
                });
            let _ = sender.send(result);
        });
        if let Some(window) = weak.upgrade() {
            window.set_status(format!("Opening stream: {}…", track.title).into());
        }
        poll_provider_stream(weak.clone(), receiver, Rc::clone(&app));
    });

    #[cfg(target_os = "android")]
    if let Some(android_app) = platform_app {
        let weak = window.as_weak();
        let app = Rc::clone(&runtime);
        let scan_app = android_app.clone();
        window.on_scan_library(move || {
            let result = android_media::scan_local_audio(&scan_app, app.borrow().database());
            if let Some(window) = weak.upgrade() {
                match result {
                    Ok(count) => window.set_status(format!("Indexed {count} audio tracks").into()),
                    Err(error) => window.set_status(error.into()),
                }
                sync_tv(&window, &app.borrow());
            }
        });

        let weak = window.as_weak();
        let app = Rc::clone(&runtime);
        let playback_app = android_app.clone();
        window.on_local_track_selected(move |track_id| {
            let track_id = TrackId(track_id.to_string());
            let source = app.borrow().database().load_track_source(&track_id);
            let result = match source {
                Ok(Some(source)) if source.uri.starts_with("content://") => {
                    android_media::open_content_uri(&playback_app, &source.uri).and_then(|file| {
                        app.borrow_mut()
                            .play_local_file(&track_id, file)
                            .map(|_| ())
                            .map_err(|error| format!("Playback failed: {error:?}"))
                    })
                }
                Ok(Some(source)) => File::open(&source.uri)
                    .map_err(|error| format!("Could not open local source: {error}"))
                    .and_then(|file| {
                        app.borrow_mut()
                            .play_local_file(&track_id, file)
                            .map(|_| ())
                            .map_err(|error| format!("Playback failed: {error:?}"))
                    }),
                Ok(None) => Err("No local source is stored for this track.".into()),
                Err(error) => Err(format!("Could not read local source: {error:?}")),
            };
            if let Some(window) = weak.upgrade() {
                if let Err(error) = result {
                    window.set_status(error.into());
                }
                sync_tv(&window, &app.borrow());
            }
        });
    }

    #[cfg(not(target_os = "android"))]
    {
        let weak = window.as_weak();
        window.on_scan_library(move || {
            if let Some(window) = weak.upgrade() {
                window.set_status("Device scanning is available on Android TV.".into());
            }
        });
        let weak = window.as_weak();
        window.on_local_track_selected(move |_| {
            if let Some(window) = weak.upgrade() {
                window.set_status("Local content playback is available on Android TV.".into());
            }
        });
        let _ = platform_app;
    }

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_toggle_play(move || {
        let mut app = app.borrow_mut();
        if app.playback().is_playing() {
            let _ = app.pause();
        } else if app.playback().is_paused() {
            let _ = app.resume();
        }
        if let Some(window) = weak.upgrade() {
            sync_tv(&window, &app);
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_previous_clicked(move || {
        let mut app = app.borrow_mut();
        let result = app.play_previous();
        if let Some(window) = weak.upgrade() {
            if let Err(error) = result {
                window.set_status(format!("Previous failed: {error:?}").into());
            }
            sync_tv(&window, &app);
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_next_clicked(move || {
        let mut app = app.borrow_mut();
        let result = app.play_next();
        if let Some(window) = weak.upgrade() {
            if let Err(error) = result {
                window.set_status(format!("Next failed: {error:?}").into());
            }
            sync_tv(&window, &app);
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_seek_to(move |position_ms| {
        let mut app = app.borrow_mut();
        let result = app.seek_to_ms(position_ms.max(0.0).round() as u64);
        if let Some(window) = weak.upgrade() {
            if let Err(error) = result {
                window.set_status(format!("Seek failed: {error:?}").into());
            }
            sync_tv(&window, &app);
        }
    });

    window.run()
}

fn poll_provider_search(
    window: slint::Weak<TvWindow>,
    receiver: Receiver<Result<Vec<Track>, String>>,
    app: Rc<RefCell<AppRuntime>>,
    provider_tracks: Rc<RefCell<Vec<Track>>>,
    provider: String,
) {
    slint::Timer::single_shot(Duration::from_millis(75), move || {
        match receiver.try_recv() {
            Ok(Ok(tracks)) => {
                let _ = app.borrow().save_provider_tracks(&tracks);
                *provider_tracks.borrow_mut() = tracks.clone();
                if let Some(window) = window.upgrade() {
                    window.set_provider_items(rows(&tracks));
                    window.set_status(
                        format!(
                            "{} results from {provider}; select a row to download and play",
                            tracks.len()
                        )
                        .into(),
                    );
                }
            }
            Ok(Err(error)) => {
                if let Some(window) = window.upgrade() {
                    window.set_status(error.into());
                }
            }
            Err(TryRecvError::Empty) => {
                poll_provider_search(window, receiver, app, provider_tracks, provider)
            }
            Err(TryRecvError::Disconnected) => {
                if let Some(window) = window.upgrade() {
                    window.set_status("Provider search stopped unexpectedly.".into());
                }
            }
        }
    });
}

fn poll_provider_download(
    window: slint::Weak<TvWindow>,
    receiver: Receiver<Result<(Track, PathBuf), String>>,
    app: Rc<RefCell<AppRuntime>>,
) {
    slint::Timer::single_shot(Duration::from_millis(75), move || {
        match receiver.try_recv() {
            Ok(Ok((track, path))) => {
                let result = app.borrow_mut().play_cached_provider_track(&track, &path);
                if let Some(window) = window.upgrade() {
                    match result {
                        Ok(_) => window.set_status(format!("Playing {}", track.title).into()),
                        Err(error) => window.set_status(
                            format!("Downloaded but playback failed: {error:?}").into(),
                        ),
                    }
                    sync_tv(&window, &app.borrow());
                }
            }
            Ok(Err(error)) => {
                if let Some(window) = window.upgrade() {
                    window.set_status(error.into());
                }
            }
            Err(TryRecvError::Empty) => poll_provider_download(window, receiver, app),
            Err(TryRecvError::Disconnected) => {
                if let Some(window) = window.upgrade() {
                    window.set_status("Provider download stopped unexpectedly.".into());
                }
            }
        }
    });
}

fn poll_provider_stream(
    window: slint::Weak<TvWindow>,
    receiver: Receiver<Result<(Track, StreamVariant, PreparedAudio), String>>,
    app: Rc<RefCell<AppRuntime>>,
) {
    slint::Timer::single_shot(Duration::from_millis(75), move || {
        match receiver.try_recv() {
            Ok(Ok((track, variant, prepared))) => {
                let mut app = app.borrow_mut();
                let result = app.play_provider_stream(&track, variant, prepared);
                if let Some(window) = window.upgrade() {
                    match result {
                        Ok(_) => window.set_status(format!("Streaming {}", track.title).into()),
                        Err(error) => window.set_status(format!("Stream failed: {error:?}").into()),
                    }
                    sync_tv(&window, &app);
                }
            }
            Ok(Err(error)) => {
                if let Some(window) = window.upgrade() {
                    window.set_status(error.into());
                }
            }
            Err(TryRecvError::Empty) => poll_provider_stream(window, receiver, app),
            Err(TryRecvError::Disconnected) => {
                if let Some(window) = window.upgrade() {
                    window.set_status("Provider stream worker stopped unexpectedly.".into());
                }
            }
        }
    });
}

fn schedule_tv_playback_clock(window: slint::Weak<TvWindow>, app: Rc<RefCell<AppRuntime>>) {
    slint::Timer::single_shot(Duration::from_millis(250), move || {
        let changed = match app.borrow_mut().tick_playback() {
            Ok(changed) => changed,
            Err(error) => {
                eprintln!("Audify TV: playback clock failed: {error:?}");
                false
            }
        };
        if let Some(window) = window.upgrade() {
            if changed {
                sync_tv(&window, &app.borrow());
            } else {
                sync_tv_playback(&window, &app.borrow());
            }
        }
        schedule_tv_playback_clock(window, app);
    });
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    let Some(data_path) = app.internal_data_path() else {
        eprintln!("Audify TV: Android did not provide an internal data directory");
        return;
    };
    let database = match AudifyDatabase::open_android_app_data(&data_path) {
        Ok(database) => database,
        Err(error) => {
            eprintln!("Audify TV: database initialization failed: {error:?}");
            return;
        }
    };
    let _ = database.import_android_shared_preferences(&data_path);
    let _ = database.import_android_smart_playlists(&data_path);
    slint::android::init(app.clone()).expect("Audify TV Slint Android initialization failed");
    run_tv(Some(database), Some(app), data_path.join("provider-cache"))
        .expect("Audify TV Rust UI failed");
}

#[cfg(not(target_os = "android"))]
pub fn main() -> Result<(), slint::PlatformError> {
    run_tv(
        None,
        None,
        std::env::temp_dir().join("audify-tv-provider-cache"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use audify_core::TrackId;

    #[test]
    fn tv_time_format_keeps_hours_and_zero_padded_seconds() {
        assert_eq!(format_tv_time(0), "0:00");
        assert_eq!(format_tv_time(65_000), "1:05");
        assert_eq!(format_tv_time(3_661_000), "1:01:01");
    }

    #[test]
    fn tv_track_row_preserves_provider_identity_and_display_metadata() {
        let track = Track {
            id: TrackId("youtube:video123".into()),
            title: "Track title".into(),
            artist: "Artist".into(),
            album: Some("Album".into()),
            duration_ms: Some(120_000),
            artwork_url: None,
        };
        let row = to_row(&track);
        assert_eq!(row.id.as_str(), "youtube:video123");
        assert_eq!(row.title.as_str(), "Track title");
        assert_eq!(row.artist.as_str(), "Artist");
        assert_eq!(row.album.as_str(), "Album");
    }

    #[test]
    fn tv_track_row_handles_missing_album_without_placeholder_data() {
        let track = Track {
            id: TrackId("local:one".into()),
            title: "Track".into(),
            artist: "Artist".into(),
            album: None,
            duration_ms: None,
            artwork_url: None,
        };
        assert_eq!(to_row(&track).album.as_str(), "");
    }

    #[test]
    fn tv_artist_collections_group_case_insensitively_and_ignore_blank_names() {
        let tracks = vec![
            Track {
                id: TrackId("one".into()),
                title: "One".into(),
                artist: "Artist A".into(),
                album: Some("X".into()),
                duration_ms: None,
                artwork_url: None,
            },
            Track {
                id: TrackId("two".into()),
                title: "Two".into(),
                artist: "artist a".into(),
                album: Some("Y".into()),
                duration_ms: None,
                artwork_url: None,
            },
            Track {
                id: TrackId("three".into()),
                title: "Three".into(),
                artist: " ".into(),
                album: None,
                duration_ms: None,
                artwork_url: None,
            },
        ];
        let artists = collection_rows(&tracks, true);
        assert_eq!(artists.len(), 1);
        assert_eq!(artists[0].title.as_str(), "Artist A");
        assert_eq!(artists[0].count.as_str(), "2 tracks");
    }

    #[test]
    fn tv_album_collections_keep_same_title_from_different_artists_separate() {
        let tracks = vec![
            Track {
                id: TrackId("one".into()),
                title: "One".into(),
                artist: "Artist A".into(),
                album: Some("Greatest Hits".into()),
                duration_ms: None,
                artwork_url: None,
            },
            Track {
                id: TrackId("two".into()),
                title: "Two".into(),
                artist: "Artist A".into(),
                album: Some("greatest hits".into()),
                duration_ms: None,
                artwork_url: None,
            },
            Track {
                id: TrackId("three".into()),
                title: "Three".into(),
                artist: "Artist B".into(),
                album: Some("Greatest Hits".into()),
                duration_ms: None,
                artwork_url: None,
            },
            Track {
                id: TrackId("four".into()),
                title: "Four".into(),
                artist: "Artist B".into(),
                album: None,
                duration_ms: None,
                artwork_url: None,
            },
        ];
        let albums = collection_rows(&tracks, false);
        assert_eq!(albums.len(), 2);
        assert!(albums.iter().any(
            |album| album.subtitle.as_str() == "Artist A" && album.count.as_str() == "2 tracks"
        ));
        assert!(albums.iter().any(
            |album| album.subtitle.as_str() == "Artist B" && album.count.as_str() == "1 tracks"
        ));
    }

    #[test]
    fn tv_playlist_detail_preserves_saved_track_order_and_skips_missing_library_rows() {
        let first = Track {
            id: TrackId("one".into()),
            title: "First".into(),
            artist: "Artist".into(),
            album: None,
            duration_ms: None,
            artwork_url: None,
        };
        let second = Track {
            id: TrackId("two".into()),
            title: "Second".into(),
            artist: "Artist".into(),
            album: None,
            duration_ms: None,
            artwork_url: None,
        };
        let playlist = Playlist {
            id: 7,
            name: "Road trip".into(),
            track_ids: vec![
                TrackId("two".into()),
                TrackId("missing".into()),
                TrackId("one".into()),
            ],
        };
        let tracks = playlist_tracks(&[first, second], &playlist);
        assert_eq!(
            tracks
                .iter()
                .map(|track| track.title.as_str())
                .collect::<Vec<_>>(),
            vec!["Second", "First"]
        );
    }

    #[test]
    fn tv_download_size_format_uses_binary_units_and_handles_zero() {
        assert_eq!(format_tv_bytes(0), "0 B");
        assert_eq!(format_tv_bytes(1024), "1.0 KB");
        assert_eq!(format_tv_bytes(1024 * 1024), "1.0 MB");
    }
}
