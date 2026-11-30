use audify_core::{
    AppDestination, AppRoute, AppTab, LyricLine, SkipSegment, SmartPlaylistDefinition,
    SmartPlaylistSort, StreamVariant, Track, TrackId, format_skip_timestamp, rank_stream_variants,
};
use audify_playback::{AudioEngine, PreparedAudio, RepeatMode};
use audify_providers::{DownloadOutcome, LrcLibProvider, LrcRedProvider, YouTubeMusicProvider};
use audify_runtime::AppRuntime;
use audify_storage::AudifyDatabase;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};
use std::time::{Duration, Instant};

enum ProviderDownloadMessage {
    Progress {
        track_id: TrackId,
        downloaded: u64,
        total: Option<u64>,
    },
    Finished(Result<(Track, std::path::PathBuf), String>),
    BatchFinished(Result<Vec<DownloadOutcome>, String>),
}

#[cfg(target_os = "android")]
mod android_download_service;
#[cfg(target_os = "android")]
mod android_media;
#[cfg(target_os = "android")]
mod android_media_session;

#[cfg(target_os = "android")]
type PlatformApp = slint::android::AndroidApp;
#[cfg(not(target_os = "android"))]
type PlatformApp = ();

#[derive(Clone, Default)]
struct DownloadNotifier {
    #[cfg(target_os = "android")]
    service: Option<Rc<android_download_service::AndroidDownloadService>>,
}

impl DownloadNotifier {
    fn new(platform_app: Option<&PlatformApp>) -> Self {
        #[cfg(target_os = "android")]
        {
            let service = platform_app.and_then(|app| {
                match android_download_service::AndroidDownloadService::new(app) {
                    Ok(service) => Some(Rc::new(service)),
                    Err(error) => {
                        eprintln!("Audify: Android download service unavailable: {error}");
                        None
                    }
                }
            });
            Self { service }
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = platform_app;
            Self::default()
        }
    }

    fn start(&self, title: &str, cancel: Arc<AtomicBool>) -> Result<(), String> {
        #[cfg(target_os = "android")]
        if let Some(service) = &self.service {
            return service.start(title, cancel);
        }
        let _ = (title, cancel);
        Ok(())
    }

    fn update(&self, title: &str, downloaded: u64, total: Option<u64>) {
        #[cfg(target_os = "android")]
        if let Some(service) = &self.service
            && let Err(error) = service.update(title, downloaded, total)
        {
            eprintln!("Audify: download notification update failed: {error}");
        }
        #[cfg(not(target_os = "android"))]
        let _ = (title, downloaded, total);
    }

    fn stop(&self) {
        #[cfg(target_os = "android")]
        if let Some(service) = &self.service
            && let Err(error) = service.stop()
        {
            eprintln!("Audify: could not stop download foreground service: {error}");
        }
    }
}

fn watch_batch_cancellation(
    batch_cancel: Arc<AtomicBool>,
    item_tokens: Vec<Arc<AtomicBool>>,
    worker_finished: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        while !worker_finished.load(Ordering::Acquire) {
            if batch_cancel.load(Ordering::Acquire) {
                for token in &item_tokens {
                    token.store(true, Ordering::Release);
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    });
}

fn should_emit_download_progress(
    last_emitted: &Mutex<HashMap<String, Instant>>,
    track_id: &TrackId,
) -> bool {
    let now = Instant::now();
    let Ok(mut last_emitted) = last_emitted.lock() else {
        return false;
    };
    if last_emitted
        .get(&track_id.0)
        .is_some_and(|last| now.duration_since(*last) < Duration::from_millis(500))
    {
        return false;
    }
    last_emitted.insert(track_id.0.clone(), now);
    true
}

slint::include_modules!();

fn run_ui(
    database: Option<AudifyDatabase>,
    platform_app: Option<PlatformApp>,
    provider_cache_directory: std::path::PathBuf,
) -> Result<(), slint::PlatformError> {
    let window = MainWindow::new()?;
    let database = database
        .unwrap_or_else(|| AudifyDatabase::in_memory().expect("failed to open preview database"));
    let runtime = Rc::new(RefCell::new(
        AppRuntime::new(database).expect("failed to initialize Audify runtime"),
    ));
    runtime
        .borrow()
        .reconcile_downloads_in(&provider_cache_directory)
        .expect("failed to reconcile provider download cache");
    let provider_tracks = Rc::new(RefCell::new(Vec::<Track>::new()));
    let active_download_cancel = Rc::new(RefCell::new(None::<Arc<AtomicBool>>));
    let active_download_items = Rc::new(RefCell::new(HashMap::<String, Arc<AtomicBool>>::new()));
    let download_notifier = DownloadNotifier::new(platform_app.as_ref());
    #[cfg(target_os = "android")]
    let media_session =
        platform_app.as_ref().and_then(
            |app| match android_media_session::AndroidMediaSession::new(app) {
                Ok(session) => Some(Rc::new(session)),
                Err(error) => {
                    eprintln!("Audify: Android MediaSession bridge unavailable: {error}");
                    None
                }
            },
        );
    #[cfg(target_os = "android")]
    let media_commands = media_session
        .as_ref()
        .map(|_| android_media_session::install_command_channel());

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_tab_selected(move |tab| {
        let tab = match tab.as_str() {
            "Home" => AppTab::Home,
            "Explore" => AppTab::Explore,
            "Library" => AppTab::Library,
            "Settings" => AppTab::Settings,
            _ => return,
        };
        app.borrow_mut().select_tab(tab);
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_search_clicked(move || {
        app.borrow_mut().open_route(AppRoute::Search);
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_history_clicked(move || {
        app.borrow_mut().open_route(AppRoute::History);
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_favorites_clicked(move || {
        app.borrow_mut().open_route(AppRoute::Favorites);
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_open_settings_category(move |category| {
        app.borrow_mut().open_route(AppRoute::SettingsSection {
            category: category.to_string(),
        });
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_setting_changed(move |key, value| {
        let key = key.to_string();
        let value = value.to_string();
        let result = app.borrow().set_setting(&key, &value);
        if let Some(window) = weak.upgrade() {
            if let Err(error) = result {
                window.set_scan_status(format!("Could not save setting: {error:?}").into());
            }
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_open_library_collection(move |collection| {
        let mut app = app.borrow_mut();
        match collection.as_str() {
            "artists" | "albums" => {
                app.open_route(AppRoute::LibraryShowAll {
                    shelf_id: collection.to_string(),
                });
            }
            _ => app.select_tab(AppTab::Library),
        }
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app);
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_open_library_entity(move |collection, entity_id| {
        let mut app = app.borrow_mut();
        if collection == "Artists" {
            app.open_route(AppRoute::ArtistShelf {
                browse_id: entity_id.to_string(),
                shelf_id: "local-library".into(),
            });
        } else if collection == "Albums" {
            app.open_route(AppRoute::LibraryShowAll {
                shelf_id: format!("album:{}", entity_id),
            });
        }
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app);
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_open_smart_playlists(move || {
        app.borrow_mut().open_route(AppRoute::SmartPlaylists);
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_create_smart_playlist(move |name| {
        let definition = SmartPlaylistDefinition {
            id: format!("smart:{}", now_ms()),
            title: name.to_string(),
            liked_only: true,
            ..SmartPlaylistDefinition::default()
        };
        let result = app.borrow().save_smart_playlist(&definition);
        if let Some(window) = weak.upgrade() {
            match result {
                Ok(()) => window.set_smart_playlist_name("".into()),
                Err(error) => window
                    .set_scan_status(format!("Could not create smart playlist: {error:?}").into()),
            }
            app.borrow_mut().open_route(AppRoute::SmartPlaylists);
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_save_smart_playlist(
        move |id,
              name,
              liked_only,
              artists,
              added_days,
              exclude_recent,
              played_days,
              not_played_days,
              minimum_plays,
              max_tracks,
              sort_by| {
            let app_ref = app.borrow();
            let existing = if id.is_empty() {
                None
            } else {
                app_ref.view_state().ok().and_then(|state| {
                    state
                        .smart_playlists
                        .into_iter()
                        .find(|item| item.id == id.as_str())
                })
            };
            let result = (|| {
                let definition = SmartPlaylistDefinition {
                    id: if id.is_empty() {
                        format!("smart:{}", now_ms())
                    } else {
                        id.to_string()
                    },
                    title: name.trim().to_string(),
                    artists: artists
                        .split(',')
                        .map(str::trim)
                        .filter(|artist| !artist.is_empty())
                        .map(str::to_string)
                        .collect(),
                    liked_only,
                    added_within_days: parse_optional_rule_number(added_days.as_str())?,
                    exclude_recent_history: exclude_recent,
                    played_within_days: parse_optional_rule_number(played_days.as_str())?,
                    not_played_within_days: parse_optional_rule_number(not_played_days.as_str())?,
                    minimum_plays: parse_optional_rule_number(minimum_plays.as_str())?,
                    sort_by: match sort_by.as_str() {
                        "MOST_PLAYED" => SmartPlaylistSort::MostPlayed,
                        "RECENTLY_PLAYED" => SmartPlaylistSort::RecentlyPlayed,
                        "RECENTLY_ADDED" => SmartPlaylistSort::RecentlyAdded,
                        "TITLE" => SmartPlaylistSort::Title,
                        _ => SmartPlaylistSort::LibraryOrder,
                    },
                    max_tracks: usize::try_from(max_tracks).unwrap_or(0),
                    paused: existing.as_ref().is_some_and(|item| item.paused),
                    included_song_ids: existing
                        .as_ref()
                        .map_or_else(Vec::new, |item| item.included_song_ids.clone()),
                };
                app_ref
                    .save_smart_playlist(&definition)
                    .map_err(|error| format!("Could not save smart playlist: {error:?}"))
            })();
            drop(app_ref);
            if let Some(window) = weak.upgrade() {
                match result {
                    Ok(()) => {
                        window.set_show_smart_playlist_editor(false);
                        window.set_smart_playlist_name("".into());
                        window.set_scan_status("Smart playlist rules saved.".into());
                    }
                    Err(message) => window.set_scan_status(message.into()),
                }
                sync_navigation(&window, &app.borrow());
            }
        },
    );

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_open_smart_playlist(move |id| {
        app.borrow_mut().open_route(AppRoute::SmartPlaylistDetail {
            playlist_id: id.to_string(),
        });
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_toggle_smart_playlist(move |id, paused| {
        let result = app.borrow().set_smart_playlist_paused(id.as_str(), paused);
        if let Some(window) = weak.upgrade() {
            if let Err(error) = result {
                window
                    .set_scan_status(format!("Could not update smart playlist: {error:?}").into());
            }
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_delete_smart_playlist(move |id| {
        let id = id.to_string();
        let mut app = app.borrow_mut();
        let is_open = matches!(
            app.navigator().visible_route(),
            Some(AppRoute::SmartPlaylistDetail { playlist_id }) if playlist_id == &id
        );
        let result = app.delete_smart_playlist(&id);
        if is_open && result.as_ref().is_ok_and(|deleted| *deleted) {
            app.back();
        }
        if let Some(window) = weak.upgrade() {
            if let Err(error) = result {
                window
                    .set_scan_status(format!("Could not delete smart playlist: {error:?}").into());
            }
            sync_navigation(&window, &app);
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_search_changed(move |query| {
        let app = app.borrow();
        let Ok(results) = app.search_library(query.as_str()) else {
            return;
        };
        let Ok(state) = app.view_state() else {
            return;
        };
        if let Some(window) = weak.upgrade() {
            window.set_search_results(track_rows(&results, &state.favorites));
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_search_submitted(move |query| {
        let app = app.borrow();
        let _ = app.record_search_query(query.as_str(), now_ms());
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app);
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    let provider_tracks_for_search = Rc::clone(&provider_tracks);
    window.on_search_jiosaavn(move |query| {
        if query.trim().is_empty() {
            if let Some(window) = weak.upgrade() {
                window.set_provider_search_results(ModelRc::new(VecModel::from(
                    Vec::<TrackRow>::new(),
                )));
                window.set_provider_search_status(
                    "Enter a song, artist, or album to search JioSaavn.".into(),
                );
            }
            return;
        }
        let manager = app.borrow().providers().clone();
        provider_tracks_for_search.borrow_mut().clear();
        let (sender, receiver) = mpsc::channel();
        let query = query.to_string();
        std::thread::spawn(move || {
            let result = manager
                .search_blocking("jiosaavn", &query)
                .map_err(|error| format!("JioSaavn search failed: {error:?}"));
            let _ = sender.send(result);
        });
        if let Some(window) = weak.upgrade() {
            window
                .set_provider_search_results(ModelRc::new(VecModel::from(Vec::<TrackRow>::new())));
            window.set_provider_search_status("Searching JioSaavn…".into());
        }
        poll_provider_search(
            weak.clone(),
            receiver,
            Rc::clone(&provider_tracks_for_search),
            Rc::clone(&app),
            "JioSaavn",
        );
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    let provider_tracks_for_search = Rc::clone(&provider_tracks);
    window.on_search_youtube(move |query| {
        if query.trim().is_empty() {
            if let Some(window) = weak.upgrade() {
                window.set_provider_search_results(ModelRc::new(VecModel::from(
                    Vec::<TrackRow>::new(),
                )));
                window.set_provider_search_status(
                    "Enter a song, artist, or album to search YouTube Music.".into(),
                );
            }
            return;
        }
        let manager = app.borrow().providers().clone();
        provider_tracks_for_search.borrow_mut().clear();
        let (sender, receiver) = mpsc::channel();
        let query = query.to_string();
        std::thread::spawn(move || {
            let result = manager
                .search_blocking("youtube", &query)
                .map_err(|error| format!("YouTube Music search failed: {error:?}"));
            let _ = sender.send(result);
        });
        if let Some(window) = weak.upgrade() {
            window
                .set_provider_search_results(ModelRc::new(VecModel::from(Vec::<TrackRow>::new())));
            window.set_provider_search_status("Searching YouTube Music…".into());
        }
        poll_provider_search(
            weak.clone(),
            receiver,
            Rc::clone(&provider_tracks_for_search),
            Rc::clone(&app),
            "YouTube Music",
        );
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    let provider_tracks_for_play = Rc::clone(&provider_tracks);
    let provider_cache_for_play = provider_cache_directory.clone();
    let active_download_for_play = Rc::clone(&active_download_cancel);
    let active_items_for_play = Rc::clone(&active_download_items);
    let notifier_for_play = download_notifier.clone();
    window.on_provider_track_selected(move |track_id| {
        let Some(track) = provider_tracks_for_play
            .borrow()
            .iter()
            .find(|track| track.id.0 == track_id.as_str())
            .cloned()
        else {
            if let Some(window) = weak.upgrade() {
                window.set_provider_search_status(
                    "That search result is no longer available. Search again.".into(),
                );
            }
            return;
        };
        if active_download_for_play.borrow().is_some() {
            if let Some(window) = weak.upgrade() {
                window.set_provider_search_status(
                    "A provider download is already active. Cancel it before starting another."
                        .into(),
                );
            }
            return;
        }
        let should_download = match app
            .borrow()
            .queue_provider_download(&track, &provider_cache_for_play)
        {
            Ok(should_download) => should_download,
            Err(error) => {
                if let Some(window) = weak.upgrade() {
                    window.set_provider_search_status(
                        format!("Could not persist download intent: {error:?}").into(),
                    );
                }
                return;
            }
        };
        if !should_download {
            if let Some(window) = weak.upgrade() {
                window.set_provider_search_status(
                    "This track is already downloaded or queued.".into(),
                );
            }
            return;
        }
        if let Err(error) = app
            .borrow()
            .mark_provider_downloads_started(std::slice::from_ref(&track))
        {
            if let Some(window) = weak.upgrade() {
                window.set_provider_search_status(
                    format!("Could not start persisted download: {error:?}").into(),
                );
            }
            return;
        }
        let manager = app.borrow().providers().clone();
        let (sender, receiver) = mpsc::channel();
        let cache_directory = provider_cache_for_play.clone();
        let worker_track = track.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        *active_download_for_play.borrow_mut() = Some(Arc::clone(&cancel));
        active_items_for_play
            .borrow_mut()
            .insert(track.id.0.clone(), Arc::clone(&cancel));
        if let Err(error) = notifier_for_play.start(&track.title, Arc::clone(&cancel)) {
            eprintln!("Audify: could not start download foreground service: {error}");
        }
        let notification_title = track.title.clone();
        let worker_cancel = Arc::clone(&cancel);
        let worker_track_id = worker_track.id.clone();
        let last_progress = Arc::new(Mutex::new(HashMap::new()));
        let worker_last_progress = Arc::clone(&last_progress);
        std::thread::spawn(move || {
            let progress_sender = sender.clone();
            let result = manager
                .download_track_blocking_with_progress(
                    &worker_track,
                    cache_directory,
                    worker_cancel,
                    move |downloaded, total| {
                        if should_emit_download_progress(&worker_last_progress, &worker_track_id) {
                            let _ = progress_sender.send(ProviderDownloadMessage::Progress {
                                track_id: worker_track_id.clone(),
                                downloaded,
                                total,
                            });
                        }
                    },
                )
                .map(|path| (worker_track, path))
                .map_err(|error| format!("Could not resolve/download provider stream: {error:?}"));
            let _ = sender.send(ProviderDownloadMessage::Finished(result));
        });
        if let Some(window) = weak.upgrade() {
            window.set_download_active(true);
            window.set_download_progress_text("Preparing resumable download…".into());
            window.set_provider_search_status(
                format!("Resolving and caching {}…", track.title).into(),
            );
        }
        poll_provider_download(
            weak.clone(),
            receiver,
            Rc::clone(&app),
            provider_cache_for_play.clone(),
            Rc::clone(&active_download_for_play),
            notifier_for_play.clone(),
            notification_title,
        );
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    let provider_tracks_for_batch = Rc::clone(&provider_tracks);
    let provider_cache_for_batch = provider_cache_directory.clone();
    let active_download_for_batch = Rc::clone(&active_download_cancel);
    let active_items_for_batch = Rc::clone(&active_download_items);
    let active_items_for_cancel = Rc::clone(&active_download_items);
    window.on_cancel_provider_download_track(move |track_id| {
        let cancelled = active_items_for_cancel
            .borrow_mut()
            .remove(track_id.as_str());
        if let Some(cancelled) = cancelled {
            cancelled.store(true, Ordering::Release);
        }
    });

    let notifier_for_batch = download_notifier.clone();
    window.on_download_all_provider_tracks(move || {
        if active_download_for_batch.borrow().is_some() {
            if let Some(window) = weak.upgrade() {
                window.set_provider_search_status(
                    "A provider download batch is already active.".into(),
                );
            }
            return;
        }
        let tracks = provider_tracks_for_batch.borrow().clone();
        if tracks.is_empty() {
            return;
        }
        let mut accepted = Vec::new();
        for track in tracks {
            match app
                .borrow()
                .queue_provider_download(&track, &provider_cache_for_batch)
            {
                Ok(true) => accepted.push(track),
                Ok(false) => {}
                Err(error) => {
                    if let Some(window) = weak.upgrade() {
                        window.set_provider_search_status(
                            format!("Could not persist download intent: {error:?}").into(),
                        );
                    }
                    return;
                }
            }
        }
        if accepted.is_empty() {
            if let Some(window) = weak.upgrade() {
                window.set_provider_search_status(
                    "All search results are already downloaded or queued.".into(),
                );
            }
            return;
        }
        if let Err(error) = app.borrow().mark_provider_downloads_started(&accepted) {
            if let Some(window) = weak.upgrade() {
                window.set_provider_search_status(
                    format!("Could not start persisted download jobs: {error:?}").into(),
                );
            }
            return;
        }
        let manager = app.borrow().providers().clone();
        let (sender, receiver) = mpsc::channel();
        let cache_directory = provider_cache_for_batch.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        *active_download_for_batch.borrow_mut() = Some(Arc::clone(&cancel));
        let mut item_tokens = active_items_for_batch.borrow_mut();
        item_tokens.clear();
        let requests = accepted
            .into_iter()
            .map(|track| {
                let token = Arc::new(AtomicBool::new(false));
                item_tokens.insert(track.id.0.clone(), Arc::clone(&token));
                (track, token)
            })
            .collect::<Vec<_>>();
        drop(item_tokens);
        let count = requests.len();
        let notification_title = format!("Downloading {count} tracks");
        if let Err(error) = notifier_for_batch.start(&notification_title, Arc::clone(&cancel)) {
            eprintln!("Audify: could not start batch download foreground service: {error}");
        }
        let worker_cancel = Arc::clone(&cancel);
        let worker_finished = Arc::new(AtomicBool::new(false));
        let last_progress = Arc::new(Mutex::new(HashMap::new()));
        let worker_last_progress = Arc::clone(&last_progress);
        let watcher_finished = Arc::clone(&worker_finished);
        let watcher_tokens = active_items_for_batch
            .borrow()
            .values()
            .cloned()
            .collect::<Vec<_>>();
        watch_batch_cancellation(Arc::clone(&cancel), watcher_tokens, watcher_finished);
        std::thread::spawn(move || {
            let progress_sender = sender.clone();
            let result = manager
                .download_tracks_blocking_with_progress(
                    requests,
                    cache_directory,
                    move |track, downloaded, total| {
                        if !worker_cancel.load(Ordering::Acquire)
                            && should_emit_download_progress(&worker_last_progress, &track.id)
                        {
                            let _ = progress_sender.send(ProviderDownloadMessage::Progress {
                                track_id: track.id.clone(),
                                downloaded,
                                total,
                            });
                        }
                    },
                )
                .map_err(|error| format!("Could not run provider download queue: {error:?}"));
            worker_finished.store(true, Ordering::Release);
            let _ = sender.send(ProviderDownloadMessage::BatchFinished(result));
        });
        if let Some(window) = weak.upgrade() {
            window.set_download_active(true);
            window.set_download_progress_text(
                format!("Queued {count} tracks · up to 4 workers").into(),
            );
            window.set_provider_search_status(
                format!("Downloading {count} unique tracks with up to four concurrent workers…")
                    .into(),
            );
        }
        poll_provider_download(
            weak.clone(),
            receiver,
            Rc::clone(&app),
            provider_cache_for_batch.clone(),
            Rc::clone(&active_download_for_batch),
            notifier_for_batch.clone(),
            notification_title,
        );
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    let provider_cache_for_resume = provider_cache_directory.clone();
    let active_download_for_resume = Rc::clone(&active_download_cancel);
    let notifier_for_resume = download_notifier.clone();
    window.on_resume_downloaded_track(move |track_id| {
        if active_download_for_resume.borrow().is_some() {
            if let Some(window) = weak.upgrade() {
                window.set_provider_search_status("A provider download is already active.".into());
            }
            return;
        }
        let id = TrackId(track_id.to_string());
        let track = match app.borrow().database().load_track(&id) {
            Ok(Some(track)) => track,
            Ok(None) => {
                if let Some(window) = weak.upgrade() {
                    window.set_provider_search_status(
                        "Track metadata for this partial download is missing.".into(),
                    );
                }
                return;
            }
            Err(error) => {
                if let Some(window) = weak.upgrade() {
                    window.set_provider_search_status(
                        format!("Could not load interrupted download: {error:?}").into(),
                    );
                }
                return;
            }
        };
        let manager = app.borrow().providers().clone();
        let cache_directory = provider_cache_for_resume.clone();
        let worker_track = track.clone();
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        *active_download_for_resume.borrow_mut() = Some(Arc::clone(&cancel));
        if let Err(error) = notifier_for_resume.start(&track.title, Arc::clone(&cancel)) {
            eprintln!("Audify: could not start download foreground service: {error}");
        }
        let notification_title = track.title.clone();
        let worker_cancel = Arc::clone(&cancel);
        let worker_track_id = worker_track.id.clone();
        let last_progress = Arc::new(Mutex::new(HashMap::new()));
        let worker_last_progress = Arc::clone(&last_progress);
        std::thread::spawn(move || {
            let progress_sender = sender.clone();
            let result = manager
                .download_track_blocking_with_progress(
                    &worker_track,
                    cache_directory,
                    worker_cancel,
                    move |downloaded, total| {
                        if should_emit_download_progress(&worker_last_progress, &worker_track_id) {
                            let _ = progress_sender.send(ProviderDownloadMessage::Progress {
                                track_id: worker_track_id.clone(),
                                downloaded,
                                total,
                            });
                        }
                    },
                )
                .map(|path| (worker_track, path))
                .map_err(|error| format!("Could not resume provider download: {error:?}"));
            let _ = sender.send(ProviderDownloadMessage::Finished(result));
        });
        if let Some(window) = weak.upgrade() {
            window.set_download_active(true);
            window.set_download_progress_text("Resuming interrupted download…".into());
            window.set_provider_search_status(format!("Resuming {}…", track.title).into());
        }
        poll_provider_download(
            weak.clone(),
            receiver,
            Rc::clone(&app),
            provider_cache_for_resume.clone(),
            Rc::clone(&active_download_for_resume),
            notifier_for_resume.clone(),
            notification_title,
        );
    });

    let weak = window.as_weak();
    let active_download_for_cancel = Rc::clone(&active_download_cancel);
    window.on_cancel_provider_download(move || {
        if let Some(cancel) = active_download_for_cancel.borrow().as_ref() {
            cancel.store(true, Ordering::Release);
            if let Some(window) = weak.upgrade() {
                window.set_provider_search_status(
                    "Cancelling download; keeping resumable data…".into(),
                );
            }
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    let provider_tracks_for_stream = Rc::clone(&provider_tracks);
    window.on_provider_stream_selected(move |track_id| {
        let Some(track) = provider_tracks_for_stream
            .borrow()
            .iter()
            .find(|track| track.id.0 == track_id.as_str())
            .cloned()
        else {
            if let Some(window) = weak.upgrade() {
                window.set_provider_search_status(
                    "That search result is no longer available. Search again.".into(),
                );
            }
            return;
        };
        let manager = app.borrow().providers().clone();
        let (sender, receiver) = mpsc::channel();
        let worker_track = track.clone();
        std::thread::spawn(move || {
            let result = manager
                .resolve_stream_blocking(&worker_track)
                .map_err(|error| format!("Could not resolve provider stream: {error:?}"))
                .and_then(|variants| {
                    let candidates = rank_stream_variants(variants, now_ms());
                    if candidates.is_empty() {
                        return Err("Provider returned no safe, unexpired audio streams.".into());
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
                        "Every provider rendition failed preparation: {}",
                        failures.join("; ")
                    ))
                });
            let _ = sender.send(result);
        });
        if let Some(window) = weak.upgrade() {
            window.set_provider_search_status(
                format!("Opening remote stream: {}…", track.title).into(),
            );
        }
        poll_provider_stream(weak.clone(), receiver, Rc::clone(&app));
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_favorite_clicked(move |track_id| {
        let app = app.borrow();
        let _ = app.toggle_favorite(&TrackId(track_id.to_string()), now_ms());
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app);
        }
    });

    let weak = window.as_weak();
    window.on_skip_range_changed(move |start, end| {
        if let Some(window) = weak.upgrade()
            && start.is_finite()
            && end.is_finite()
            && start >= 0.0
            && end > start
        {
            window.set_skip_range_label(
                format!(
                    "In {} – Out {}",
                    format_skip_timestamp(start.round() as u64),
                    format_skip_timestamp(end.round() as u64),
                )
                .into(),
            );
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_add_skip_segment(move |start, end| {
        let result = (|| -> Result<u64, &'static str> {
            if !start.is_finite() || !end.is_finite() || start < 0.0 || end < 0.0 {
                return Err("Skip range values must be finite and non-negative");
            }
            let start_ms = start.round() as u64;
            let end_ms = end.round() as u64;
            if end_ms <= start_ms {
                return Err("End time must be after start time");
            }
            let app = app.borrow_mut();
            let track = app
                .view_state()
                .map_err(|_| "Could not read current track")?
                .current_track
                .ok_or("No track is currently selected")?;
            if track.duration_ms.is_some_and(|duration| end_ms > duration) {
                return Err("End time exceeds track duration");
            }
            let mut segments = app
                .skip_segments_for_track(&track.id)
                .map_err(|_| "Could not load saved skip ranges")?;
            segments.push(SkipSegment { start_ms, end_ms });
            app.set_skip_segments_for_track(&track.id, &segments)
                .map_err(|_| "Could not save skip ranges")?;
            Ok(track.duration_ms.unwrap_or(15_000).min(15_000))
        })();
        if let Some(window) = weak.upgrade() {
            match result {
                Ok(default_end_ms) => {
                    window.set_skip_segment_start_ms(0.0);
                    window.set_skip_segment_end_ms(default_end_ms as f32);
                    window.set_skip_range_label(
                        format!(
                            "In {} – Out {}",
                            format_skip_timestamp(0),
                            format_skip_timestamp(default_end_ms)
                        )
                        .into(),
                    );
                    window.set_editing_skip_segment_index(-1);
                    window.set_scan_status(
                        "Skip range saved. Playback will skip this section automatically.".into(),
                    );
                }
                Err(message) => window.set_scan_status(message.into()),
            }
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_save_skip_segment(move |index, start, end| {
        let result = (|| -> Result<u64, &'static str> {
            if !start.is_finite() || !end.is_finite() || start < 0.0 || end < 0.0 {
                return Err("Skip range values must be finite and non-negative");
            }
            let start_ms = start.round() as u64;
            let end_ms = end.round() as u64;
            if end_ms <= start_ms {
                return Err("End time must be after start time");
            }
            let app = app.borrow();
            let track = app
                .view_state()
                .map_err(|_| "Could not read current track")?
                .current_track
                .ok_or("No track is currently selected")?;
            if track.duration_ms.is_some_and(|duration| end_ms > duration) {
                return Err("End time exceeds track duration");
            }
            let mut segments = app
                .skip_segments_for_track(&track.id)
                .map_err(|_| "Could not load saved skip ranges")?;
            let index = usize::try_from(index).map_err(|_| "Invalid skip range index")?;
            if index >= segments.len() {
                return Err("Skip range no longer exists");
            }
            segments[index] = SkipSegment { start_ms, end_ms };
            app.set_skip_segments_for_track(&track.id, &segments)
                .map_err(|_| "Could not save skip ranges")?;
            Ok(track.duration_ms.unwrap_or(15_000).min(15_000))
        })();
        if let Some(window) = weak.upgrade() {
            match result {
                Ok(default_end_ms) => {
                    window.set_skip_segment_start_ms(0.0);
                    window.set_skip_segment_end_ms(default_end_ms as f32);
                    window.set_skip_range_label(
                        format!(
                            "In {} – Out {}",
                            format_skip_timestamp(0),
                            format_skip_timestamp(default_end_ms)
                        )
                        .into(),
                    );
                    window.set_editing_skip_segment_index(-1);
                    window.set_scan_status("Skip range updated.".into());
                }
                Err(message) => window.set_scan_status(message.into()),
            }
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_clear_skip_segments(move || {
        let result = (|| {
            let app = app.borrow();
            let track = app
                .view_state()
                .map_err(|_| "Could not read current track")?
                .current_track
                .ok_or("No track is currently selected")?;
            app.set_skip_segments_for_track(&track.id, &[])
                .map_err(|_| "Could not clear skip ranges")
        })();
        if let Some(window) = weak.upgrade() {
            window.set_editing_skip_segment_index(-1);
            window.set_scan_status(
                if result.is_ok() {
                    "Skip ranges cleared."
                } else {
                    "Could not clear skip ranges."
                }
                .into(),
            );
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_remove_skip_segment(move |index| {
        let result = (|| {
            let app = app.borrow();
            let track = app
                .view_state()
                .map_err(|_| "Could not read current track")?
                .current_track
                .ok_or("No track is currently selected")?;
            let mut segments = app
                .skip_segments_for_track(&track.id)
                .map_err(|_| "Could not load saved skip ranges")?;
            let index = usize::try_from(index).map_err(|_| "Invalid skip range index")?;
            if index >= segments.len() {
                return Err("Skip range no longer exists");
            }
            segments.remove(index);
            app.set_skip_segments_for_track(&track.id, &segments)
                .map_err(|_| "Could not save skip ranges")
        })();
        if let Some(window) = weak.upgrade() {
            window.set_editing_skip_segment_index(-1);
            window.set_scan_status(
                if result.is_ok() {
                    "Skip range removed."
                } else {
                    "Could not remove skip range."
                }
                .into(),
            );
            sync_navigation(&window, &app.borrow());
        }
    });

    #[cfg(target_os = "android")]
    if let Some(android_app) = platform_app {
        let weak = window.as_weak();
        let app = Rc::clone(&runtime);
        let scan_android_app = android_app.clone();
        window.on_scan_library_clicked(move || {
            let result =
                android_media::scan_local_audio(&scan_android_app, app.borrow().database());
            if let Some(window) = weak.upgrade() {
                match result {
                    Ok(count) => {
                        window.set_scan_status(format!("Indexed {count} audio tracks").into())
                    }
                    Err(message) => window.set_scan_status(message.into()),
                }
                sync_navigation(&window, &app.borrow());
            }
        });

        let weak = window.as_weak();
        let app = Rc::clone(&runtime);
        let playback_android_app = android_app.clone();
        window.on_track_selected(move |track_id| {
            let track_id = TrackId(track_id.to_string());
            let source = app.borrow().database().load_track_source(&track_id);
            let result = match source {
                Ok(Some(source)) => {
                    android_media::open_content_uri(&playback_android_app, &source.uri)
                        .map_err(|error| error.to_string())
                        .and_then(|file| {
                            app.borrow_mut()
                                .play_local_file(&track_id, file)
                                .map(|_| ())
                                .map_err(|error| format!("Playback failed: {error:?}"))
                        })
                }
                Ok(None) => Err("No local source is stored for this track.".into()),
                Err(error) => Err(format!("Could not read local source: {error:?}")),
            };
            if let Some(window) = weak.upgrade() {
                if let Err(message) = result {
                    window.set_scan_status(message.into());
                }
                sync_navigation(&window, &app.borrow());
            }
        });
    }

    #[cfg(not(target_os = "android"))]
    {
        let weak = window.as_weak();
        window.on_scan_library_clicked(move || {
            if let Some(window) = weak.upgrade() {
                window.set_scan_status("Device scanning is available in the Android app.".into());
            }
        });
        let weak = window.as_weak();
        window.on_track_selected(move |_| {
            if let Some(window) = weak.upgrade() {
                window.set_scan_status("Local playback is available on Android.".into());
            }
        });
        let _ = platform_app;
    }

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_back_clicked(move || {
        app.borrow_mut().back();
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_listen_together_clicked(move || {
        app.borrow_mut().open_route(AppRoute::ListenTogether);
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_player_expand_clicked(move || {
        app.borrow_mut().open_route(AppRoute::NowPlaying);
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_play_clicked(move || {
        let mut app = app.borrow_mut();
        if app.playback().is_playing() {
            let _ = app.pause();
        } else if app.playback().is_paused() {
            let _ = app.resume();
        }
        if let Some(window) = weak.upgrade()
            && let Ok(state) = app.view_state()
        {
            window.set_playing(state.is_playing);
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_seek_to(move |position_ms| {
        let mut app = app.borrow_mut();
        match app.seek_to_ms(position_ms.max(0.0).round() as u64) {
            Ok(()) => {
                if let Some(window) = weak.upgrade() {
                    sync_navigation(&window, &app);
                }
            }
            Err(error) => {
                if let Some(window) = weak.upgrade() {
                    window.set_scan_status(format!("Seek failed: {error:?}").into());
                }
            }
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_previous_clicked(move || {
        let mut app = app.borrow_mut();
        let _ = app.play_previous();
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app);
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_next_clicked(move || {
        let mut app = app.borrow_mut();
        let _ = app.play_next();
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app);
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_shuffle_clicked(move || {
        let mut app = app.borrow_mut();
        if let Ok(state) = app.view_state() {
            let _ = app.set_shuffle(!state.shuffle_enabled);
        }
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app);
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_repeat_clicked(move || {
        let mut app = app.borrow_mut();
        if let Ok(state) = app.view_state() {
            let next = match state.repeat_mode {
                RepeatMode::Off => RepeatMode::All,
                RepeatMode::All => RepeatMode::One,
                RepeatMode::One => RepeatMode::Off,
            };
            let _ = app.set_repeat_mode(next);
        }
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app);
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_queue_clicked(move || {
        app.borrow_mut().open_route(AppRoute::PlayerQueue);
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_queue_play(move |occurrence_id| {
        let result = occurrence_id
            .parse::<u64>()
            .map_err(|_| "Invalid queue occurrence".to_owned())
            .and_then(|id| {
                app.borrow_mut()
                    .play_queue_occurrence(id)
                    .map_err(|error| format!("Could not play queue item: {error:?}"))
            });
        if let Some(window) = weak.upgrade() {
            match result {
                Ok(()) => window.set_scan_status("Playing selected queue item.".into()),
                Err(message) => window.set_scan_status(message.into()),
            }
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_queue_remove(move |occurrence_id| {
        let result = occurrence_id
            .parse::<u64>()
            .map_err(|_| "Invalid queue occurrence".to_owned())
            .and_then(|id| {
                app.borrow_mut()
                    .remove_queue_occurrence(id)
                    .map_err(|error| format!("Could not remove queue item: {error:?}"))
            });
        if let Some(window) = weak.upgrade() {
            match result {
                Ok(true) => window.set_scan_status("Queue item removed.".into()),
                Ok(false) => window.set_scan_status("Queue item was already removed.".into()),
                Err(message) => window.set_scan_status(message.into()),
            }
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_queue_move(move |occurrence_id, offset| {
        let result = occurrence_id
            .parse::<u64>()
            .map_err(|_| "Invalid queue occurrence".to_owned())
            .and_then(|id| {
                app.borrow_mut()
                    .move_queue_occurrence(id, offset)
                    .map_err(|error| format!("Could not reorder queue: {error:?}"))
            });
        if let Some(window) = weak.upgrade() {
            match result {
                Ok(true) => window.set_scan_status("Queue order updated.".into()),
                Ok(false) => window
                    .set_scan_status("Queue item cannot move farther in that direction.".into()),
                Err(message) => window.set_scan_status(message.into()),
            }
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_lyrics_clicked(move || {
        app.borrow_mut().open_route(AppRoute::Lyrics);
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_fetch_lyrics(move || {
        let track = app
            .borrow()
            .view_state()
            .ok()
            .and_then(|state| state.current_track);
        let Some(track) = track else {
            if let Some(window) = weak.upgrade() {
                window.set_lyrics_status(
                    "Start or select a track before searching for lyrics.".into(),
                );
            }
            return;
        };
        if let Ok(Some(source)) = app.borrow_mut().restore_cached_lyrics(&track.id) {
            if let Some(window) = weak.upgrade() {
                window.set_lyrics_status(
                    format!("Loaded cached lyrics from {source} (available offline).").into(),
                );
                sync_navigation(&window, &app.borrow());
            }
            return;
        }
        let provider = LrcLibProvider::new();
        let worker_track = track.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let lrclib = provider.lyrics_blocking(&worker_track);
            if let Ok(lines) = &lrclib
                && !lines.is_empty()
            {
                let _ = sender.send(Ok((lines.clone(), "LRCLIB")));
                return;
            }
            let lrc_red = LrcRedProvider::new().lyrics_blocking(&worker_track, None);
            if let Ok(lines) = &lrc_red
                && !lines.is_empty()
            {
                let _ = sender.send(Ok((lines.clone(), "lrc.red")));
                return;
            }
            let youtube = worker_track.id.0.strip_prefix("youtube:").map(|video_id| {
                let youtube_provider = YouTubeMusicProvider::new();
                let transcript = youtube_provider.transcript_lyrics_blocking(video_id);
                if let Ok(lines) = &transcript
                    && !lines.is_empty()
                {
                    return Ok((lines.clone(), "YouTube captions"));
                }
                let lyrics = youtube_provider.lyrics_blocking(video_id);
                if let Ok(lines) = &lyrics
                    && !lines.is_empty()
                {
                    return Ok((lines.clone(), "YouTube Music"));
                }
                if transcript.is_err() && lyrics.is_err() {
                    return Err(format!(
                        "YouTube captions: {transcript:?}; Lyrics tab: {lyrics:?}"
                    ));
                }
                Ok((Vec::new(), "none"))
            });
            let result = match youtube {
                Some(Ok((lines, source))) if !lines.is_empty() => Ok((lines, source)),
                Some(Err(error)) => Err(format!(
                    "LRCLIB: {lrclib:?}; lrc.red: {lrc_red:?}; YouTube Music: {error:?}"
                )),
                _ if lrclib.is_err() || lrc_red.is_err() => Err(format!(
                    "LRCLIB: {lrclib:?}; lrc.red: {lrc_red:?}; YouTube Music lyrics unavailable"
                )),
                _ => Ok((Vec::new(), "none")),
            };
            let _ = sender.send(result);
        });
        if let Some(window) = weak.upgrade() {
            window.set_lyrics_status(
                format!(
                    "Searching synchronized and catalogue lyrics for {} — {}…",
                    track.title, track.artist
                )
                .into(),
            );
        }
        poll_lyrics_fetch(weak.clone(), receiver, Rc::clone(&app), track.id.clone());
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_create_playlist(move |name| {
        let result = app.borrow().create_playlist(name.as_str());
        if let Some(window) = weak.upgrade() {
            match result {
                Ok(_) => window.set_playlist_name("".into()),
                Err(error) => {
                    window.set_scan_status(format!("Could not create playlist: {error:?}").into())
                }
            }
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_rename_playlist(move |playlist_id, name| {
        let result = app
            .borrow()
            .rename_playlist(playlist_id as i64, name.as_str());
        if let Some(window) = weak.upgrade() {
            if let Err(error) = result {
                window.set_scan_status(format!("Could not rename playlist: {error:?}").into());
            }
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_delete_playlist(move |playlist_id| {
        let playlist_id = playlist_id as i64;
        let mut app = app.borrow_mut();
        let is_open = matches!(
            app.navigator().visible_route(),
            Some(AppRoute::LocalPlaylist { playlist_id: open_id }) if *open_id == playlist_id
        );
        let result = app.delete_playlist(playlist_id);
        if is_open && result.as_ref().is_ok_and(|deleted| *deleted) {
            app.back();
        }
        if let Some(window) = weak.upgrade() {
            if result.as_ref().is_ok_and(|deleted| *deleted)
                && window.get_active_playlist_id() == playlist_id as i32
            {
                window.set_active_playlist_id(-1);
            }
            if let Err(error) = result {
                window.set_scan_status(format!("Could not delete playlist: {error:?}").into());
            }
            sync_navigation(&window, &app);
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_add_to_playlist(move |playlist_id, track_id| {
        let result = app
            .borrow()
            .add_to_playlist(playlist_id as i64, &TrackId(track_id.to_string()));
        if let Some(window) = weak.upgrade() {
            match result {
                Ok(()) => window.set_scan_status("Added track to playlist.".into()),
                Err(error) => {
                    window.set_scan_status(format!("Could not add track: {error:?}").into())
                }
            }
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_open_playlist(move |playlist_id| {
        app.borrow_mut().open_route(AppRoute::LocalPlaylist {
            playlist_id: playlist_id as i64,
        });
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_open_download_manager(move || {
        app.borrow_mut().open_route(AppRoute::Downloads);
        if let Some(window) = weak.upgrade() {
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_play_downloaded_track(move |track_id| {
        let result = app
            .borrow_mut()
            .play_downloaded_track(&TrackId(track_id.to_string()));
        if let Some(window) = weak.upgrade() {
            match result {
                Ok(_) => window.set_scan_status("Playing downloaded audio offline.".into()),
                Err(error) => {
                    window.set_scan_status(format!("Offline playback failed: {error:?}").into())
                }
            }
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_remove_downloaded_track(move |track_id| {
        let result = app.borrow().remove_download(&TrackId(track_id.to_string()));
        if let Some(window) = weak.upgrade() {
            match result {
                Ok(true) => window.set_scan_status("Downloaded file removed.".into()),
                Ok(false) => window.set_scan_status("Download was already removed.".into()),
                Err(error) => {
                    window.set_scan_status(format!("Could not remove download: {error:?}").into())
                }
            }
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_optimize_download_storage(move || {
        let budget_gb = app
            .borrow()
            .get_setting("download_storage_budget_gb")
            .ok()
            .flatten()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| matches!(value, 1 | 2 | 5 | 10))
            .unwrap_or(2);
        let budget_bytes = budget_gb * 1024 * 1024 * 1024;
        let result = app.borrow().evict_downloads_to_budget(budget_bytes);
        if let Some(window) = weak.upgrade() {
            match result {
                Ok(summary) if summary.removed_tracks == 0 => {
                    window.set_scan_status(format!(
                        "Offline cache is {}; no unqueued downloads needed removal.",
                        format_bytes(summary.bytes_after)
                    ).into());
                }
                Ok(summary) => {
                    let status = if summary.bytes_after > summary.budget_bytes {
                        format!(
                            "Removed {} old downloads and freed {}. Cache remains at {} because queued downloads are protected or active transfers are not evictable.",
                            summary.removed_tracks,
                            format_bytes(summary.bytes_before.saturating_sub(summary.bytes_after)),
                            format_bytes(summary.bytes_after)
                        )
                    } else {
                        format!(
                            "Removed {} old downloads and freed {}. Offline cache is now {}.",
                            summary.removed_tracks,
                            format_bytes(summary.bytes_before.saturating_sub(summary.bytes_after)),
                            format_bytes(summary.bytes_after)
                        )
                    };
                    window.set_scan_status(status.into());
                }
                Err(error) => window.set_scan_status(
                    format!("Could not optimize offline storage: {error:?}").into(),
                ),
            }
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_remove_playlist_track(move |playlist_id, index| {
        let result = app
            .borrow()
            .remove_playlist_track_at(playlist_id as i64, index as usize);
        if let Some(window) = weak.upgrade() {
            if let Err(error) = result {
                window
                    .set_scan_status(format!("Could not remove playlist track: {error:?}").into());
            }
            sync_navigation(&window, &app.borrow());
        }
    });

    let weak = window.as_weak();
    let app = Rc::clone(&runtime);
    window.on_move_playlist_track(move |playlist_id, from, to| {
        let result =
            app.borrow()
                .move_playlist_track(playlist_id as i64, from as usize, to as usize);
        if let Some(window) = weak.upgrade() {
            if let Err(error) = result {
                window.set_scan_status(format!("Could not reorder playlist: {error:?}").into());
            }
            sync_navigation(&window, &app.borrow());
        }
    });

    sync_navigation(&window, &runtime.borrow());
    schedule_playback_clock(window.as_weak(), Rc::clone(&runtime));
    // Drain the durable provider queue after the UI and lifecycle adapters are
    // ready. Interrupted jobs resolve a fresh signed URL and resume only when
    // their saved HTTP validator still matches the remote object.
    match runtime.borrow().pending_provider_downloads() {
        Ok(pending) if !pending.is_empty() => {
            if let Err(error) = runtime.borrow().mark_provider_downloads_started(&pending) {
                window.set_provider_search_status(
                    format!("Could not restore queued downloads: {error:?}").into(),
                );
            } else {
                let manager = runtime.borrow().providers().clone();
                let cancel = Arc::new(AtomicBool::new(false));
                *active_download_cancel.borrow_mut() = Some(Arc::clone(&cancel));
                let mut item_tokens = active_download_items.borrow_mut();
                item_tokens.clear();
                let requests = pending
                    .iter()
                    .cloned()
                    .map(|track| {
                        let token = Arc::new(AtomicBool::new(false));
                        item_tokens.insert(track.id.0.clone(), Arc::clone(&token));
                        (track, token)
                    })
                    .collect::<Vec<_>>();
                drop(item_tokens);
                let count = requests.len();
                let title = format!("Resuming {count} downloads");
                if let Err(error) = download_notifier.start(&title, Arc::clone(&cancel)) {
                    eprintln!("Audify: could not start restored download notification: {error}");
                }
                let (sender, receiver) = mpsc::channel();
                let cache_directory = provider_cache_directory.clone();
                let worker_cancel = Arc::clone(&cancel);
                let worker_finished = Arc::new(AtomicBool::new(false));
                let last_progress = Arc::new(Mutex::new(HashMap::new()));
                let worker_last_progress = Arc::clone(&last_progress);
                let watcher_tokens = active_download_items
                    .borrow()
                    .values()
                    .cloned()
                    .collect::<Vec<_>>();
                watch_batch_cancellation(
                    Arc::clone(&cancel),
                    watcher_tokens,
                    Arc::clone(&worker_finished),
                );
                std::thread::spawn(move || {
                    let progress_sender = sender.clone();
                    let result = manager
                        .download_tracks_blocking_with_progress(
                            requests,
                            cache_directory,
                            move |track, downloaded, total| {
                                if !worker_cancel.load(Ordering::Acquire)
                                    && should_emit_download_progress(
                                        &worker_last_progress,
                                        &track.id,
                                    )
                                {
                                    let _ =
                                        progress_sender.send(ProviderDownloadMessage::Progress {
                                            track_id: track.id.clone(),
                                            downloaded,
                                            total,
                                        });
                                }
                            },
                        )
                        .map_err(|error| format!("Could not resume provider queue: {error:?}"));
                    worker_finished.store(true, Ordering::Release);
                    let _ = sender.send(ProviderDownloadMessage::BatchFinished(result));
                });
                window.set_download_active(true);
                window.set_download_progress_text(
                    format!("Restoring {count} queued tracks · up to 4 workers").into(),
                );
                window.set_provider_search_status(
                    format!("Resuming {count} queued or interrupted downloads…").into(),
                );
                poll_provider_download(
                    window.as_weak(),
                    receiver,
                    Rc::clone(&runtime),
                    provider_cache_directory.clone(),
                    Rc::clone(&active_download_cancel),
                    download_notifier.clone(),
                    title,
                );
            }
        }
        Ok(_) => {}
        Err(error) => window.set_provider_search_status(
            format!("Could not inspect saved download queue: {error:?}").into(),
        ),
    }
    #[cfg(target_os = "android")]
    if let (Some(session), Some(commands)) = (media_session.as_ref(), media_commands) {
        let active = Rc::new(std::cell::Cell::new(false));
        schedule_media_session(Rc::clone(&runtime), Rc::clone(session), Rc::clone(&active));
        poll_media_commands(
            window.as_weak(),
            Rc::clone(&runtime),
            commands,
            Rc::new(std::cell::Cell::new(false)),
            Rc::new(std::cell::Cell::new(None)),
        );
    }
    let result = window.run();
    #[cfg(target_os = "android")]
    if let Some(session) = media_session {
        let _ = session.stop();
    }
    result
}

fn schedule_playback_clock(weak_window: slint::Weak<MainWindow>, app: Rc<RefCell<AppRuntime>>) {
    slint::Timer::single_shot(Duration::from_millis(100), move || {
        let (changed, clock, ended) = {
            let mut app = app.borrow_mut();
            let ended = app.playback().state() == audify_playback::EngineState::Ended;
            let changed = app.tick_playback().unwrap_or(false);
            let playback = app.playback();
            let clock = playback.current_track().cloned().map(|track| {
                let position_ms = playback.elapsed().as_millis().min(u64::MAX as u128) as u64;
                (track, position_ms, playback.is_playing(), ended)
            });
            (changed, clock, ended)
        };
        if let Some(window) = weak_window.upgrade() {
            let has_clock = clock.is_some();
            if let Some((track, position_ms, playing, ended)) = clock {
                window.set_track_title(track.title.into());
                window.set_artist_name(track.artist.into());
                window.set_playing(playing);
                window.set_playback_position_ms(position_ms as f32);
                let duration_ms = track.duration_ms.unwrap_or_default();
                window.set_playback_duration_ms(duration_ms as f32);
                window.set_playback_progress(if duration_ms == 0 {
                    0.0
                } else {
                    (position_ms as f32 / duration_ms as f32).clamp(0.0, 1.0)
                });
                if ended {
                    window.set_scan_status(if playing {
                        "Playing next track.".into()
                    } else {
                        "Playback finished.".into()
                    });
                }
            }
            if changed {
                if ended {
                    if !has_clock {
                        window.set_playing(false);
                        window.set_scan_status("Playback finished.".into());
                    }
                } else {
                    window.set_scan_status("Skipped configured section.".into());
                }
                if !has_clock {
                    window.set_playing(false);
                }
                sync_navigation(&window, &app.borrow());
            }
        }
        schedule_playback_clock(weak_window, app);
    });
}

#[cfg(target_os = "android")]
fn schedule_media_session(
    app: Rc<RefCell<AppRuntime>>,
    session: Rc<android_media_session::AndroidMediaSession>,
    active: Rc<std::cell::Cell<bool>>,
) {
    slint::Timer::single_shot(Duration::from_millis(1_000), move || {
        if let Ok(state) = app.borrow().view_state() {
            if state.current_track.is_some() {
                if let Err(error) = session.update(&state) {
                    eprintln!("Audify: MediaSession state update failed: {error}");
                }
                active.set(true);
            } else if active.replace(false) {
                let _ = session.stop();
            }
        }
        schedule_media_session(app, session, active);
    });
}

#[cfg(target_os = "android")]
fn poll_media_commands(
    window: slint::Weak<MainWindow>,
    app: Rc<RefCell<AppRuntime>>,
    receiver: Receiver<android_media_session::MediaCommand>,
    focus_paused: Rc<std::cell::Cell<bool>>,
    ducked_volume: Rc<std::cell::Cell<Option<f32>>>,
) {
    slint::Timer::single_shot(Duration::from_millis(100), move || {
        let mut changed = false;
        while let Ok(command) = receiver.try_recv() {
            use android_media_session::MediaCommand;
            let mut app = app.borrow_mut();
            match command {
                MediaCommand::Play => {
                    if app.playback().is_paused() {
                        changed |= app.resume().is_ok();
                    }
                }
                MediaCommand::Pause => {
                    focus_paused.set(false);
                    if let Some(volume) = ducked_volume.take() {
                        app.set_playback_volume(volume);
                    }
                    changed |= app.pause().is_ok();
                }
                MediaCommand::Next => changed |= app.play_next().is_ok(),
                MediaCommand::Previous => changed |= app.play_previous().is_ok(),
                MediaCommand::SeekTo(position_ms) => {
                    changed |= app.seek_to_ms(position_ms).is_ok();
                }
                MediaCommand::FocusLoss => {
                    if let Some(volume) = ducked_volume.take() {
                        app.set_playback_volume(volume);
                    }
                    focus_paused.set(false);
                    changed |= app.pause().is_ok();
                }
                MediaCommand::FocusLossTransient => {
                    if let Some(volume) = ducked_volume.take() {
                        app.set_playback_volume(volume);
                    }
                    if app.playback().is_playing() {
                        focus_paused.set(true);
                        changed |= app.pause().is_ok();
                    }
                }
                MediaCommand::FocusDuck => {
                    if ducked_volume.get().is_none() {
                        let volume = app.playback_volume();
                        ducked_volume.set(Some(volume));
                        app.set_playback_volume(volume * 0.2);
                    }
                }
                MediaCommand::FocusGain => {
                    if let Some(volume) = ducked_volume.take() {
                        app.set_playback_volume(volume);
                    }
                    if focus_paused.replace(false) {
                        changed |= app.resume().is_ok();
                    }
                }
                MediaCommand::Noisy => {
                    focus_paused.set(false);
                    if let Some(volume) = ducked_volume.take() {
                        app.set_playback_volume(volume);
                    }
                    if app.playback().is_playing() {
                        changed |= app.pause().is_ok();
                    }
                }
            }
        }
        if changed && let Some(window) = window.upgrade() {
            sync_navigation(&window, &app.borrow());
        }
        poll_media_commands(window, app, receiver, focus_paused, ducked_volume);
    });
}

fn sync_navigation(window: &MainWindow, runtime: &AppRuntime) {
    let Ok(state) = runtime.view_state() else {
        window.set_empty_state("Unable to load your library.".into());
        return;
    };
    window.set_selected_tab(state.selected_tab.to_string().into());
    let route = match &state.destination {
        AppDestination::Tab(_) => String::new(),
        AppDestination::Route(entry) => route_label(&entry.route),
        AppDestination::Release { .. } => "Release".into(),
    };
    window.set_current_route(route.into());
    let (browse_entity_name, browse_tracks) = match &state.destination {
        AppDestination::Route(entry) => match &entry.route {
            AppRoute::LibraryShowAll { shelf_id } if shelf_id == "artists" => {
                (String::new(), library_collection_rows(&state.library, true))
            }
            AppRoute::LibraryShowAll { shelf_id } if shelf_id == "albums" => (
                String::new(),
                library_collection_rows(&state.library, false),
            ),
            AppRoute::LibraryShowAll { shelf_id } if shelf_id.starts_with("album:") => {
                let album = shelf_id.trim_start_matches("album:").to_string();
                let tracks = state
                    .library
                    .iter()
                    .filter(|track| track.album.as_deref() == Some(album.as_str()))
                    .cloned()
                    .collect::<Vec<_>>();
                (album, track_rows_vec(&tracks, &state.favorites))
            }
            AppRoute::ArtistShelf { browse_id, .. } => {
                let tracks = state
                    .library
                    .iter()
                    .filter(|track| track.artist.eq_ignore_ascii_case(browse_id))
                    .cloned()
                    .collect::<Vec<_>>();
                (browse_id.clone(), track_rows_vec(&tracks, &state.favorites))
            }
            _ => (String::new(), Vec::new()),
        },
        _ => (String::new(), Vec::new()),
    };
    window.set_browse_entity_name(browse_entity_name.into());
    window.set_browse_entity_items(ModelRc::new(VecModel::from(browse_tracks)));
    window.set_show_listen_together(runtime.show_listen_together_tab().unwrap_or(false));
    window.set_settings_theme_mode(
        runtime
            .get_setting("theme_mode")
            .ok()
            .flatten()
            .unwrap_or_else(|| "DARK".into())
            .to_ascii_lowercase()
            .into(),
    );
    window.set_settings_wifi_only_downloads(
        runtime
            .get_setting("wifi_only_downloads")
            .ok()
            .flatten()
            .is_none_or(|value| value.eq_ignore_ascii_case("true")),
    );
    window.set_settings_auto_download_liked(
        runtime
            .get_setting("auto_download_liked_songs")
            .ok()
            .flatten()
            .is_some_and(|value| value.eq_ignore_ascii_case("true")),
    );
    window.set_settings_download_liked(
        runtime
            .get_setting("download_liked_songs")
            .ok()
            .flatten()
            .is_some_and(|value| value.eq_ignore_ascii_case("true")),
    );
    let download_budget_gb = runtime
        .get_setting("download_storage_budget_gb")
        .ok()
        .flatten()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| matches!(value, 1 | 2 | 5 | 10))
        .unwrap_or(2);
    window.set_settings_download_budget_gb(download_budget_gb.to_string().into());
    window.set_settings_crossfade_on_skip(
        runtime
            .get_setting("crossfade_on_skip")
            .ok()
            .flatten()
            .is_some_and(|value| value.eq_ignore_ascii_case("true")),
    );
    window.set_library_items(track_rows(&state.library, &state.favorites));
    let playlist_rows = state
        .playlists
        .iter()
        .map(|playlist| PlaylistRow {
            id: playlist.id as i32,
            name: SharedString::from(playlist.name.as_str()),
            track_count: playlist.track_ids.len() as i32,
        })
        .collect::<Vec<_>>();
    window.set_playlist_items(ModelRc::new(VecModel::from(playlist_rows)));
    let download_rows = state
        .downloads
        .iter()
        .filter_map(|download| {
            let track = runtime
                .database()
                .load_track(&download.track_id)
                .ok()
                .flatten()?;
            Some(DownloadRow {
                id: SharedString::from(download.track_id.0.as_str()),
                title: SharedString::from(track.title.as_str()),
                artist: SharedString::from(track.artist.as_str()),
                details: SharedString::from(format!(
                    "{} · {}",
                    format_bytes(download.bytes_downloaded),
                    download.state
                )),
                playable: download.state == "completed",
                resumable: download.state == "interrupted",
            })
        })
        .collect::<Vec<_>>();
    window.set_download_items(ModelRc::new(VecModel::from(download_rows)));
    let cached_bytes = state
        .downloads
        .iter()
        .filter(|download| matches!(download.state.as_str(), "completed" | "interrupted"))
        .fold(0_u64, |total, download| {
            total.saturating_add(download.bytes_downloaded)
        });
    window.set_download_storage_summary(
        format!(
            "Offline cache: {} · budget: {} GB",
            format_bytes(cached_bytes),
            download_budget_gb
        )
        .into(),
    );
    let selected_playlist_id = match &state.destination {
        AppDestination::Route(entry) => match &entry.route {
            AppRoute::LocalPlaylist { playlist_id } => Some(*playlist_id),
            _ => None,
        },
        _ => None,
    };
    window.set_selected_playlist_id(selected_playlist_id.map_or(-1, |id| id as i32));
    let playlist_tracks = selected_playlist_id
        .and_then(|id| runtime.database().load_playlist(id).ok().flatten())
        .map(|playlist| {
            playlist
                .track_ids
                .iter()
                .filter_map(|id| runtime.database().load_track(id).ok().flatten())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    window.set_playlist_track_items(track_rows(&playlist_tracks, &state.favorites));
    let recent_tracks: Vec<Track> = state
        .history
        .iter()
        .map(|(track, _)| track.clone())
        .collect();
    window.set_recent_items(track_rows(&recent_tracks, &state.favorites));
    let history_tracks = state
        .history
        .iter()
        .map(|(track, _)| track.clone())
        .collect::<Vec<_>>();
    window.set_history_items(track_rows(&history_tracks, &state.favorites));
    window.set_favorites_items(track_rows(&state.favorites, &state.favorites));
    let smart_playlist_rows = state
        .smart_playlists
        .iter()
        .map(|playlist| SmartPlaylistRow {
            id: SharedString::from(playlist.id.as_str()),
            title: SharedString::from(playlist.title.as_str()),
            paused: playlist.paused,
            track_count: runtime
                .evaluate_smart_playlist(&playlist.id, now_ms() / 1000)
                .map_or(0, |tracks| tracks.len() as i32),
            liked_only: playlist.liked_only,
            artists: SharedString::from(playlist.artists.join(", ")),
            added_within_days: SharedString::from(
                playlist
                    .added_within_days
                    .map_or_else(String::new, |days| days.to_string()),
            ),
            exclude_recent: playlist.exclude_recent_history,
            played_within_days: SharedString::from(
                playlist
                    .played_within_days
                    .map_or_else(String::new, |days| days.to_string()),
            ),
            not_played_within_days: SharedString::from(
                playlist
                    .not_played_within_days
                    .map_or_else(String::new, |days| days.to_string()),
            ),
            minimum_plays: SharedString::from(
                playlist
                    .minimum_plays
                    .map_or_else(String::new, |plays| plays.to_string()),
            ),
            sort_by: SharedString::from(match playlist.sort_by {
                SmartPlaylistSort::LibraryOrder => "LIBRARY_ORDER",
                SmartPlaylistSort::MostPlayed => "MOST_PLAYED",
                SmartPlaylistSort::RecentlyPlayed => "RECENTLY_PLAYED",
                SmartPlaylistSort::RecentlyAdded => "RECENTLY_ADDED",
                SmartPlaylistSort::Title => "TITLE",
            }),
            max_tracks: playlist.max_tracks as i32,
        })
        .collect::<Vec<_>>();
    window.set_smart_playlist_items(ModelRc::new(VecModel::from(smart_playlist_rows)));
    let selected_smart_playlist_id = match &state.destination {
        AppDestination::Route(entry) => match &entry.route {
            AppRoute::SmartPlaylistDetail { playlist_id } => Some(playlist_id.as_str()),
            _ => None,
        },
        _ => None,
    };
    window.set_selected_smart_playlist_id(selected_smart_playlist_id.unwrap_or_default().into());
    let smart_playlist_tracks = selected_smart_playlist_id
        .and_then(|id| runtime.evaluate_smart_playlist(id, now_ms() / 1000).ok())
        .unwrap_or_default();
    window.set_smart_playlist_track_items(track_rows(&smart_playlist_tracks, &state.favorites));
    let providers = state
        .providers
        .iter()
        .map(|provider| ProviderRow {
            id: SharedString::from(provider.id.as_str()),
            name: SharedString::from(provider.name.as_str()),
            configured: provider.configured,
        })
        .collect::<Vec<_>>();
    window.set_provider_items(ModelRc::new(VecModel::from(providers)));
    let queue_rows = state
        .queue
        .iter()
        .enumerate()
        .map(|(index, entry)| QueueRow {
            occurrence_id: SharedString::from(entry.occurrence_id.to_string()),
            title: SharedString::from(entry.track.title.as_str()),
            artist: SharedString::from(entry.track.artist.as_str()),
            duration: SharedString::from(format_duration(entry.track.duration_ms)),
            is_current: state.current_occurrence_id == Some(entry.occurrence_id),
            can_move_up: index > 0,
            can_move_down: index + 1 < state.queue.len(),
        })
        .collect::<Vec<_>>();
    window.set_queue_rows(ModelRc::new(VecModel::from(queue_rows)));
    let lyric_rows = state
        .lyrics
        .iter()
        .enumerate()
        .map(|(index, line)| LyricRow {
            timestamp: SharedString::from(format_timestamp(line.start_ms)),
            text: SharedString::from(line.text.as_str()),
            active: state.active_lyric_index == Some(index),
        })
        .collect::<Vec<_>>();
    window.set_lyric_items(ModelRc::new(VecModel::from(lyric_rows)));
    let skip_segment_rows = state
        .current_skip_segments
        .iter()
        .enumerate()
        .map(|(index, segment)| SkipSegmentRow {
            index: index as i32,
            start: SharedString::from(format_skip_timestamp(segment.start_ms)),
            end: SharedString::from(format_skip_timestamp(segment.end_ms)),
            start_ms: segment.start_ms as f32,
            end_ms: segment.end_ms as f32,
        })
        .collect::<Vec<_>>();
    window.set_skip_segment_items(ModelRc::new(VecModel::from(skip_segment_rows)));
    window.set_shuffle_enabled(state.shuffle_enabled);
    window.set_repeat_mode_label(
        match state.repeat_mode {
            RepeatMode::Off => "Off",
            RepeatMode::All => "All",
            RepeatMode::One => "One",
        }
        .into(),
    );
    let search_results = runtime
        .search_library(window.get_search_query().as_str())
        .unwrap_or_default();
    window.set_search_results(track_rows(&search_results, &state.favorites));
    window.set_player_visible(state.current_track.is_some());
    if let Some(track) = state.current_track {
        if window.get_skip_editor_track_id() != track.id.0.as_str() {
            let default_end_ms = track.duration_ms.unwrap_or(15_000).min(15_000);
            window.set_skip_editor_track_id(track.id.0.clone().into());
            window.set_skip_segment_start_ms(0.0);
            window.set_skip_segment_end_ms(default_end_ms as f32);
            window.set_editing_skip_segment_index(-1);
            window.set_skip_range_label(
                format!(
                    "In {} – Out {}",
                    format_skip_timestamp(0),
                    format_skip_timestamp(default_end_ms)
                )
                .into(),
            );
        }
        window.set_track_title(track.title.into());
        window.set_artist_name(track.artist.into());
        window.set_playing(state.is_playing);
        let progress = track
            .duration_ms
            .filter(|duration| *duration > 0)
            .map_or(0.0, |duration| {
                (state.position_ms as f32 / duration as f32).clamp(0.0, 1.0)
            });
        window.set_playback_progress(progress);
        window.set_playback_position_ms(state.position_ms as f32);
        window.set_playback_duration_ms(track.duration_ms.unwrap_or_default() as f32);
    } else {
        window.set_playback_position_ms(0.0);
        window.set_playback_duration_ms(0.0);
    }
    window.set_loading(false);
}

fn track_rows(tracks: &[Track], favorites: &[Track]) -> ModelRc<TrackRow> {
    ModelRc::new(VecModel::from(track_rows_vec(tracks, favorites)))
}

fn track_rows_vec(tracks: &[Track], favorites: &[Track]) -> Vec<TrackRow> {
    let favorite_ids: std::collections::HashSet<&str> =
        favorites.iter().map(|track| track.id.0.as_str()).collect();
    tracks
        .iter()
        .map(|track| TrackRow {
            id: SharedString::from(track.id.0.as_str()),
            title: SharedString::from(track.title.as_str()),
            artist: SharedString::from(track.artist.as_str()),
            album: SharedString::from(track.album.as_deref().unwrap_or_default()),
            duration: SharedString::from(format_duration(track.duration_ms)),
            favorite: favorite_ids.contains(track.id.0.as_str()),
        })
        .collect::<Vec<_>>()
}

fn library_collection_rows(tracks: &[Track], artists: bool) -> Vec<TrackRow> {
    let mut grouped = std::collections::BTreeMap::<String, Vec<&Track>>::new();
    for track in tracks {
        let key = if artists {
            track.artist.trim()
        } else {
            track.album.as_deref().unwrap_or_default().trim()
        };
        if !key.is_empty() {
            grouped.entry(key.to_string()).or_default().push(track);
        }
    }
    grouped
        .into_iter()
        .map(|(name, members)| TrackRow {
            id: SharedString::from(name.as_str()),
            title: SharedString::from(name.as_str()),
            artist: SharedString::from(if artists {
                "Artist"
            } else {
                members
                    .first()
                    .map_or("Unknown artist", |track| track.artist.as_str())
            }),
            album: SharedString::default(),
            duration: SharedString::from(format!("{} tracks", members.len())),
            favorite: false,
        })
        .collect()
}

fn format_duration(duration_ms: Option<u64>) -> String {
    let Some(duration_ms) = duration_ms else {
        return String::new();
    };
    let total_seconds = duration_ms / 1000;
    format!("{}:{:02}", total_seconds / 60, total_seconds % 60)
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn format_download_progress(downloaded: u64, total: Option<u64>) -> String {
    match total {
        Some(total) if total > 0 => format!(
            "Downloaded {} of {} ({:.0}%)",
            format_bytes(downloaded),
            format_bytes(total),
            (downloaded as f64 / total as f64 * 100.0).clamp(0.0, 100.0)
        ),
        _ => format!("Downloaded {}", format_bytes(downloaded)),
    }
}

fn format_timestamp(timestamp_ms: u64) -> String {
    let total_seconds = timestamp_ms / 1000;
    format!("{}:{:02}", total_seconds / 60, total_seconds % 60)
}

fn parse_optional_rule_number(value: &str) -> Result<Option<u32>, String> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    value
        .trim()
        .parse::<u32>()
        .map(Some)
        .map_err(|_| "Smart playlist rule values must be whole numbers".into())
}

fn poll_provider_search(
    window: slint::Weak<MainWindow>,
    receiver: Receiver<Result<Vec<Track>, String>>,
    provider_tracks: Rc<RefCell<Vec<Track>>>,
    app: Rc<RefCell<AppRuntime>>,
    provider_name: &'static str,
) {
    slint::Timer::single_shot(Duration::from_millis(75), move || {
        match receiver.try_recv() {
            Ok(Ok(tracks)) => {
                if let Some(window) = window.upgrade() {
                    if let Err(error) = app.borrow().save_provider_tracks(&tracks) {
                        window.set_provider_search_status(
                            format!("Could not save provider results: {error:?}").into(),
                        );
                        return;
                    }
                    *provider_tracks.borrow_mut() = tracks.clone();
                    let rows = track_rows_vec(&tracks, &[]);
                    window.set_provider_search_results(ModelRc::new(VecModel::from(rows)));
                    window.set_provider_search_status(
                        format!("{} {provider_name} catalogue results", tracks.len()).into(),
                    );
                }
            }
            Ok(Err(error)) => {
                if let Some(window) = window.upgrade() {
                    window.set_provider_search_status(error.into());
                }
            }
            Err(TryRecvError::Empty) => {
                poll_provider_search(window, receiver, provider_tracks, app, provider_name)
            }
            Err(TryRecvError::Disconnected) => {
                if let Some(window) = window.upgrade() {
                    window.set_provider_search_status(
                        format!("{provider_name} search worker stopped unexpectedly.").into(),
                    );
                }
            }
        }
    });
}

fn poll_provider_download(
    window: slint::Weak<MainWindow>,
    receiver: Receiver<ProviderDownloadMessage>,
    app: Rc<RefCell<AppRuntime>>,
    cache_directory: std::path::PathBuf,
    active_cancel: Rc<RefCell<Option<Arc<AtomicBool>>>>,
    notifier: DownloadNotifier,
    notification_title: String,
) {
    slint::Timer::single_shot(Duration::from_millis(75), move || {
        match receiver.try_recv() {
            Ok(ProviderDownloadMessage::Progress {
                track_id,
                downloaded,
                total,
            }) => {
                notifier.update(&notification_title, downloaded, total);
                if let Err(error) = app
                    .borrow()
                    .update_download_progress(&track_id, downloaded, total)
                {
                    eprintln!("Audify: could not persist download progress: {error:?}");
                }
                if let Some(window) = window.upgrade() {
                    window.set_download_progress_text(
                        format_download_progress(downloaded, total).into(),
                    );
                    sync_navigation(&window, &app.borrow());
                }
                poll_provider_download(
                    window,
                    receiver,
                    app,
                    cache_directory,
                    active_cancel,
                    notifier,
                    notification_title,
                );
            }
            Ok(ProviderDownloadMessage::Finished(Ok((track, path)))) => {
                *active_cancel.borrow_mut() = None;
                notifier.stop();
                let mut app = app.borrow_mut();
                let result = app.play_cached_provider_track(&track, &path);
                if result.is_ok() {
                    app.open_route(AppRoute::NowPlaying);
                }
                if let Some(window) = window.upgrade() {
                    window.set_download_active(false);
                    match result {
                        Ok(_) => window
                            .set_provider_search_status(format!("Playing {}", track.title).into()),
                        Err(error) => window.set_provider_search_status(
                            format!("Downloaded audio could not be played: {error:?}").into(),
                        ),
                    }
                    sync_navigation(&window, &app);
                }
            }
            Ok(ProviderDownloadMessage::Finished(Err(error))) => {
                *active_cancel.borrow_mut() = None;
                notifier.stop();
                let _ = app.borrow().reconcile_downloads_in(&cache_directory);
                if let Some(window) = window.upgrade() {
                    window.set_download_active(false);
                    window.set_provider_search_status(error.into());
                    sync_navigation(&window, &app.borrow());
                }
            }
            Ok(ProviderDownloadMessage::BatchFinished(Ok(outcomes))) => {
                *active_cancel.borrow_mut() = None;
                notifier.stop();
                let mut completed = 0usize;
                let mut failed = Vec::new();
                {
                    let app_ref = app.borrow();
                    for outcome in outcomes {
                        match outcome.result {
                            Ok(path) => {
                                match app_ref.record_completed_download(&outcome.track, &path) {
                                    Ok(()) => completed += 1,
                                    Err(error) => {
                                        failed.push(format!("{}: {error:?}", outcome.track.title))
                                    }
                                }
                            }
                            Err(error) => {
                                failed.push(format!("{}: {error:?}", outcome.track.title))
                            }
                        }
                    }
                    let _ = app_ref.reconcile_downloads_in(&cache_directory);
                }
                if let Some(window) = window.upgrade() {
                    window.set_download_active(false);
                    window.set_download_progress_text("".into());
                    let summary = if failed.is_empty() {
                        format!("Saved {completed} tracks for offline playback.")
                    } else {
                        format!(
                            "Saved {completed} tracks; {} failed or were cancelled. See Downloads to resume interrupted items.",
                            failed.len()
                        )
                    };
                    let detail = failed.into_iter().take(3).collect::<Vec<_>>().join(" · ");
                    window.set_provider_search_status(if detail.is_empty() {
                        summary.into()
                    } else {
                        format!("{summary} {detail}").into()
                    });
                    sync_navigation(&window, &app.borrow());
                }
            }
            Ok(ProviderDownloadMessage::BatchFinished(Err(error))) => {
                *active_cancel.borrow_mut() = None;
                notifier.stop();
                let _ = app.borrow().reconcile_downloads_in(&cache_directory);
                if let Some(window) = window.upgrade() {
                    window.set_download_active(false);
                    window.set_provider_search_status(error.into());
                    sync_navigation(&window, &app.borrow());
                }
            }
            Err(TryRecvError::Empty) => poll_provider_download(
                window,
                receiver,
                app,
                cache_directory,
                active_cancel,
                notifier,
                notification_title,
            ),
            Err(TryRecvError::Disconnected) => {
                *active_cancel.borrow_mut() = None;
                notifier.stop();
                if let Some(window) = window.upgrade() {
                    window.set_download_active(false);
                    window.set_provider_search_status(
                        "Provider download worker stopped unexpectedly.".into(),
                    );
                }
            }
        }
    });
}

fn poll_provider_stream(
    window: slint::Weak<MainWindow>,
    receiver: Receiver<Result<(Track, StreamVariant, PreparedAudio), String>>,
    app: Rc<RefCell<AppRuntime>>,
) {
    slint::Timer::single_shot(Duration::from_millis(75), move || {
        match receiver.try_recv() {
            Ok(Ok((track, variant, prepared))) => {
                let mut app = app.borrow_mut();
                let result = app.play_provider_stream(&track, variant, prepared);
                if result.is_ok() {
                    app.open_route(AppRoute::NowPlaying);
                }
                if let Some(window) = window.upgrade() {
                    match result {
                        Ok(_) => window.set_provider_search_status(
                            format!("Streaming {} directly over HTTPS ranges.", track.title).into(),
                        ),
                        Err(error) => window.set_provider_search_status(
                            format!("Remote stream could not be started: {error:?}").into(),
                        ),
                    }
                    sync_navigation(&window, &app);
                }
            }
            Ok(Err(error)) => {
                if let Some(window) = window.upgrade() {
                    window.set_provider_search_status(error.into());
                }
            }
            Err(TryRecvError::Empty) => poll_provider_stream(window, receiver, app),
            Err(TryRecvError::Disconnected) => {
                if let Some(window) = window.upgrade() {
                    window.set_provider_search_status(
                        "Provider stream worker stopped unexpectedly.".into(),
                    );
                }
            }
        }
    });
}

fn poll_lyrics_fetch(
    window: slint::Weak<MainWindow>,
    receiver: Receiver<Result<(Vec<LyricLine>, &'static str), String>>,
    app: Rc<RefCell<AppRuntime>>,
    track_id: TrackId,
) {
    slint::Timer::single_shot(Duration::from_millis(75), move || {
        match receiver.try_recv() {
            Ok(Ok((lines, source))) => {
                let count = lines.len();
                let cache_failed = if count == 0 {
                    app.borrow_mut().set_lyrics(lines);
                    false
                } else {
                    let cached =
                        app.borrow_mut()
                            .set_lyrics_for_track(&track_id, source, lines.clone());
                    if cached.is_err() {
                        app.borrow_mut().set_lyrics(lines);
                    }
                    cached.is_err()
                };
                if let Some(window) = window.upgrade() {
                    window.set_lyrics_status(if count == 0 {
                        "No lyrics were found in LRCLIB, lrc.red, or YouTube Music.".into()
                    } else if cache_failed {
                        format!(
                            "Loaded {count} lines from {source}; offline cache could not be saved."
                        )
                        .into()
                    } else {
                        format!("Loaded and cached {count} lyric lines from {source}.").into()
                    });
                    sync_navigation(&window, &app.borrow());
                }
            }
            Ok(Err(error)) => {
                if let Some(window) = window.upgrade() {
                    window.set_lyrics_status(error.into());
                }
            }
            Err(TryRecvError::Empty) => poll_lyrics_fetch(window, receiver, app, track_id),
            Err(TryRecvError::Disconnected) => {
                if let Some(window) = window.upgrade() {
                    window.set_lyrics_status("LRCLIB worker stopped unexpectedly.".into());
                }
            }
        }
    });
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            duration.as_millis().min(u64::MAX as u128) as u64
        })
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

fn route_label(route: &AppRoute) -> String {
    match route {
        AppRoute::Search => "Search".into(),
        AppRoute::NowPlaying => "Now Playing".into(),
        AppRoute::PlayerQueue => "Queue".into(),
        AppRoute::Lyrics => "Lyrics".into(),
        AppRoute::Settings => "Settings".into(),
        AppRoute::AccountScrobbling => "Account & Scrobbling".into(),
        AppRoute::Sources => "Sources".into(),
        AppRoute::WearOs => "Wear OS".into(),
        AppRoute::ListenTogether => "Listen Together".into(),
        AppRoute::Equalizer => "Equalizer".into(),
        AppRoute::Replay => "Replay".into(),
        AppRoute::History => "History".into(),
        AppRoute::Favorites => "Favorites".into(),
        AppRoute::Discord => "Discord".into(),
        AppRoute::Spotify => "Spotify".into(),
        AppRoute::Downloads => "Download Manager".into(),
        AppRoute::SmartPlaylists => "Smart Playlists".into(),
        AppRoute::SmartPlaylistCreate => "Create Smart Playlist".into(),
        AppRoute::SmartPlaylistDetail { .. } => "Smart Playlist".into(),
        AppRoute::LocalPlaylist { .. } => "Playlist".into(),
        AppRoute::Podcasts { .. } => "Podcasts".into(),
        AppRoute::LibraryShowAll { shelf_id } if shelf_id == "artists" => "Artists".into(),
        AppRoute::LibraryShowAll { shelf_id } if shelf_id == "albums" => "Albums".into(),
        AppRoute::LibraryShowAll { shelf_id } if shelf_id.starts_with("album:") => "Album".into(),
        AppRoute::LibraryShowAll { .. } => "Library".into(),
        AppRoute::ArtistShelf { .. } => "Artist".into(),
        AppRoute::Moods => "Moods".into(),
        AppRoute::SettingsSection { category } => category.clone(),
        AppRoute::SettingsChoice { choice } => choice.clone(),
        AppRoute::EqualizerPresets => "Equalizer Presets".into(),
    }
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    let Some(internal_data_path) = app.internal_data_path() else {
        eprintln!("Audify: Android did not provide an internal data directory");
        return;
    };
    let database = match AudifyDatabase::open_android_app_data(&internal_data_path) {
        Ok(database) => database,
        Err(error) => {
            eprintln!("Audify: failed to open compatible library database: {error:?}");
            return;
        }
    };
    if let Err(error) = database.import_android_shared_preferences(&internal_data_path) {
        eprintln!("Audify: legacy preferences import failed: {error:?}");
    }
    if let Err(error) = database.import_android_smart_playlists(&internal_data_path) {
        eprintln!("Audify: legacy smart playlist import failed: {error:?}");
    }
    slint::android::init(app.clone()).expect("failed to initialize Slint Android backend");
    run_ui(
        Some(database),
        Some(app),
        internal_data_path.join("provider-cache"),
    )
    .expect("Audify Rust UI failed");
}

#[cfg(not(target_os = "android"))]
pub fn main() -> Result<(), slint::PlatformError> {
    run_ui(None, None, std::env::temp_dir().join("audify-rust-cache"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn download_progress_is_bounded_and_handles_unknown_total() {
        assert_eq!(
            super::format_download_progress(512, Some(1024)),
            "Downloaded 512 B of 1.0 KB (50%)"
        );
        assert_eq!(
            super::format_download_progress(2048, None),
            "Downloaded 2.0 KB"
        );
        assert!(super::format_download_progress(2048, Some(1024)).ends_with("(100%)"));
    }

    #[test]
    fn batch_cancellation_fans_out_to_each_active_track_token() {
        let batch_cancel = Arc::new(AtomicBool::new(false));
        let first = Arc::new(AtomicBool::new(false));
        let second = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        watch_batch_cancellation(
            Arc::clone(&batch_cancel),
            vec![Arc::clone(&first), Arc::clone(&second)],
            Arc::clone(&finished),
        );
        batch_cancel.store(true, Ordering::Release);
        let deadline = std::time::Instant::now() + Duration::from_millis(250);
        while !first.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(first.load(Ordering::Acquire));
        assert!(second.load(Ordering::Acquire));
        finished.store(true, Ordering::Release);
    }

    #[test]
    fn download_progress_throttle_is_independent_per_track() {
        let progress = Mutex::new(HashMap::new());
        let first = TrackId("youtube:first".into());
        let second = TrackId("jiosaavn:second".into());
        assert!(should_emit_download_progress(&progress, &first));
        assert!(!should_emit_download_progress(&progress, &first));
        assert!(should_emit_download_progress(&progress, &second));
        progress
            .lock()
            .unwrap()
            .insert(first.0.clone(), Instant::now() - Duration::from_secs(1));
        assert!(should_emit_download_progress(&progress, &first));
    }

    use super::*;

    fn track(id: &str, title: &str, artist: &str, album: &str) -> Track {
        Track {
            id: TrackId(id.into()),
            title: title.into(),
            artist: artist.into(),
            album: Some(album.into()),
            duration_ms: Some(180_000),
            artwork_url: None,
        }
    }

    #[test]
    fn local_artist_and_album_collections_group_tracks_and_count_members() {
        let library = vec![
            track("one", "First", "Artist A", "Album X"),
            track("two", "Second", "Artist A", "Album X"),
            track("three", "Third", "Artist B", "Album Y"),
        ];
        let artists = library_collection_rows(&library, true);
        assert_eq!(artists.len(), 2);
        assert_eq!(artists[0].title.as_str(), "Artist A");
        assert_eq!(artists[0].duration.as_str(), "2 tracks");

        let albums = library_collection_rows(&library, false);
        assert_eq!(albums.len(), 2);
        assert_eq!(albums[0].title.as_str(), "Album X");
        assert_eq!(albums[0].artist.as_str(), "Artist A");
        assert_eq!(albums[0].duration.as_str(), "2 tracks");
    }
}
