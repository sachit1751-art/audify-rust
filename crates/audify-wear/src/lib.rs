pub mod protocol;

#[cfg(target_os = "android")]
mod android_link;

#[cfg(any(target_os = "android", test))]
use protocol::WearSnapshot;
#[cfg(target_os = "android")]
use protocol::{
    CMD_LIKE, CMD_NEXT, CMD_OUTPUTS, CMD_PODCAST_PLAY, CMD_PODCASTS, CMD_PREVIOUS, CMD_QUEUE,
    CMD_REPEAT, CMD_SEEK, CMD_SELECT_OUTPUT, CMD_SHUFFLE, CMD_SKIP_TO, CMD_SKIP_TO_ENTRY, CMD_SYNC,
    CMD_TOGGLE, CMD_VOLUME, LinkState, PodcastPlayRequest,
};
use slint::ComponentHandle;
#[cfg(target_os = "android")]
use slint::{ModelRc, VecModel};
#[cfg(target_os = "android")]
use std::cell::RefCell;
#[cfg(target_os = "android")]
use std::rc::Rc;
#[cfg(target_os = "android")]
use std::sync::mpsc::{self, Receiver, TryRecvError};
#[cfg(target_os = "android")]
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "android")]
use android_link::AndroidWearLink;

slint::include_modules!();

#[cfg(target_os = "android")]
fn wall_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(any(target_os = "android", test))]
fn format_time(milliseconds: u64) -> String {
    let seconds = milliseconds / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

#[cfg(any(target_os = "android", test))]
fn seek_target(position_ms: u64, duration_ms: u64, delta_ms: i64) -> u64 {
    (position_ms as i128 + delta_ms as i128)
        .clamp(0, duration_ms as i128)
        .min(u64::MAX as i128) as u64
}

#[cfg(target_os = "android")]
fn sync_snapshot(window: &WearWindow, snapshot: &WearSnapshot, selected_feed: Option<&str>) {
    window.set_link_status(match snapshot.link {
        LinkState::Connecting => "Connecting to phone…".into(),
        LinkState::NoPhone => "Phone not reachable".into(),
        LinkState::Connected => "Connected to phone".into(),
    });
    if let Some(now) = &snapshot.now_playing {
        let position = now.position_at(wall_time_ms());
        window.set_track_title(now.title.clone().into());
        window.set_artist(now.artist.clone().into());
        window.set_playing(now.playing);
        window.set_progress(if now.duration_ms == 0 {
            0.0
        } else {
            (position as f32 / now.duration_ms as f32).clamp(0.0, 1.0)
        });
        window.set_elapsed(format_time(position).into());
        window.set_duration(format_time(now.duration_ms).into());
        window.set_can_like(now.can_like);
        window.set_liked(now.liked);
        window.set_shuffle(now.shuffle);
        window.set_repeat_mode(now.repeat_mode);
        window.set_volume_label(
            now.volume
                .map_or_else(
                    || "Volume unavailable".to_owned(),
                    |(current, maximum)| format!("Phone volume {current}/{maximum}"),
                )
                .into(),
        );
    } else if snapshot.heard {
        window.set_track_title("Nothing playing".into());
        window.set_artist("Start playback on your phone".into());
        window.set_playing(false);
        window.set_progress(0.0);
        window.set_can_like(false);
        window.set_liked(false);
        window.set_volume_label("Volume unavailable".into());
    }
    let queue = snapshot
        .queue
        .iter()
        .map(|row| WearQueueItem {
            key: row.stable_key().into(),
            index: row.index as i32,
            title: row.title.clone().into(),
            artist: row.artist.clone().into(),
            current: snapshot.queue_current_index == Some(row.index),
        })
        .collect::<Vec<_>>();
    window.set_queue_items(ModelRc::new(VecModel::from(queue)));
    let outputs = snapshot
        .outputs
        .iter()
        .map(|output| WearOutputItem {
            id: output.id,
            name: output.name.clone().into(),
            kind: output.kind.clone().into(),
            active: output.active,
        })
        .collect::<Vec<_>>();
    window.set_outputs_items(ModelRc::new(VecModel::from(outputs)));
    let shows = snapshot
        .podcasts
        .iter()
        .map(|show| WearPodcastShowItem {
            id: show.feed_id.clone().into(),
            title: show.title.clone().into(),
            description: show.description.clone().into(),
            category: show.category.clone().into(),
            episode_count: show.episodes.len() as i32,
        })
        .collect::<Vec<_>>();
    window.set_podcast_shows(ModelRc::new(VecModel::from(shows)));
    let episodes = selected_feed
        .and_then(|feed_id| {
            snapshot
                .podcasts
                .iter()
                .find(|show| show.feed_id == feed_id)
        })
        .map(|show| {
            show.episodes
                .iter()
                .map(|episode| WearPodcastEpisodeItem {
                    id: episode.episode_id.clone().into(),
                    title: episode.title.clone().into(),
                    published: episode.published.clone().into(),
                    duration: format_time(episode.duration_ms).into(),
                    progress: format_time(episode.position_ms).into(),
                    completed: episode.completed,
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    window.set_podcast_episodes(ModelRc::new(VecModel::from(episodes)));
}

fn run_wear(
    #[cfg(target_os = "android")] link: Option<AndroidWearLink>,
    #[cfg(not(target_os = "android"))] _link: Option<()>,
) -> Result<(), slint::PlatformError> {
    let window = WearWindow::new()?;
    #[cfg(target_os = "android")]
    let snapshot = Rc::new(RefCell::new(WearSnapshot::default()));
    #[cfg(target_os = "android")]
    let selected_feed = Rc::new(RefCell::new(None::<String>));

    #[cfg(target_os = "android")]
    if let Some(link) = link {
        schedule_snapshot(
            window.as_weak(),
            link.clone(),
            Rc::clone(&snapshot),
            Rc::clone(&selected_feed),
            true,
        );

        let weak = window.as_weak();
        let link_for_command = link.clone();
        window.on_toggle_play(move || {
            send_command(weak.clone(), link_for_command.clone(), CMD_TOGGLE, "")
        });

        let weak = window.as_weak();
        let link_for_command = link.clone();
        window.on_next_clicked(move || {
            send_command(weak.clone(), link_for_command.clone(), CMD_NEXT, "")
        });

        let weak = window.as_weak();
        let link_for_command = link.clone();
        window.on_previous_clicked(move || {
            send_command(weak.clone(), link_for_command.clone(), CMD_PREVIOUS, "")
        });

        let weak = window.as_weak();
        let link_for_command = link.clone();
        window.on_volume_step(move |steps| {
            if steps != 0 {
                send_command(
                    weak.clone(),
                    link_for_command.clone(),
                    CMD_VOLUME,
                    &steps.to_string(),
                );
            }
        });

        let weak = window.as_weak();
        let link_for_command = link.clone();
        let state = Rc::clone(&snapshot);
        window.on_seek_backward(move || {
            let target =
                state.borrow().now_playing.as_ref().map(|now| {
                    seek_target(now.position_at(wall_time_ms()), now.duration_ms, -15_000)
                });
            if let Some(target) = target {
                send_command(
                    weak.clone(),
                    link_for_command.clone(),
                    CMD_SEEK,
                    &target.to_string(),
                );
            }
        });

        let weak = window.as_weak();
        let link_for_command = link.clone();
        let state = Rc::clone(&snapshot);
        window.on_seek_forward(move || {
            let target =
                state.borrow().now_playing.as_ref().map(|now| {
                    seek_target(now.position_at(wall_time_ms()), now.duration_ms, 15_000)
                });
            if let Some(target) = target {
                send_command(
                    weak.clone(),
                    link_for_command.clone(),
                    CMD_SEEK,
                    &target.to_string(),
                );
            }
        });

        let weak = window.as_weak();
        let link_for_command = link.clone();
        window.on_like_clicked(move || {
            send_command(weak.clone(), link_for_command.clone(), CMD_LIKE, "")
        });

        let weak = window.as_weak();
        let link_for_command = link.clone();
        let state = Rc::clone(&snapshot);
        window.on_shuffle_clicked(move || {
            if state.borrow().now_playing.is_some() {
                send_command(weak.clone(), link_for_command.clone(), CMD_SHUFFLE, "");
            }
        });

        let weak = window.as_weak();
        let link_for_command = link.clone();
        let state = Rc::clone(&snapshot);
        window.on_repeat_clicked(move || {
            let current = state
                .borrow()
                .now_playing
                .as_ref()
                .map_or(0, |now| now.repeat_mode);
            let next = match current {
                0 => 2,
                2 => 1,
                _ => 0,
            };
            send_command(
                weak.clone(),
                link_for_command.clone(),
                CMD_REPEAT,
                &next.to_string(),
            );
        });

        let weak = window.as_weak();
        let link_for_command = link.clone();
        window.on_open_queue(move || {
            if let Some(window) = weak.upgrade() {
                window.set_route("queue".into());
            }
            send_command(weak.clone(), link_for_command.clone(), CMD_QUEUE, "");
        });

        let weak = window.as_weak();
        window.on_open_more(move || {
            if let Some(window) = weak.upgrade() {
                window.set_route("more".into());
            }
        });

        let weak = window.as_weak();
        let link_for_command = link.clone();
        window.on_open_outputs(move || {
            if let Some(window) = weak.upgrade() {
                window.set_route("outputs".into());
            }
            send_command(weak.clone(), link_for_command.clone(), CMD_OUTPUTS, "");
        });

        let weak = window.as_weak();
        let link_for_command = link.clone();
        window.on_open_podcasts(move || {
            if let Some(window) = weak.upgrade() {
                window.set_route("podcasts".into());
            }
            send_command(weak.clone(), link_for_command.clone(), CMD_PODCASTS, "");
        });

        let weak = window.as_weak();
        let state = Rc::clone(&snapshot);
        let selected = Rc::clone(&selected_feed);
        window.on_podcast_select(move |feed_id| {
            *selected.borrow_mut() = Some(feed_id.to_string());
            if let Some(window) = weak.upgrade() {
                window.set_route("episodes".into());
                sync_snapshot(&window, &state.borrow(), selected.borrow().as_deref());
            }
        });

        let weak = window.as_weak();
        let link_for_command = link.clone();
        let selected = Rc::clone(&selected_feed);
        window.on_podcast_play(move |episode_id| {
            let Some(feed_id) = selected.borrow().clone() else {
                return;
            };
            let payload = PodcastPlayRequest {
                feed_id,
                episode_id: episode_id.to_string(),
            }
            .encode();
            send_command(
                weak.clone(),
                link_for_command.clone(),
                CMD_PODCAST_PLAY,
                &payload,
            );
            if let Some(window) = weak.upgrade() {
                window.set_route("player".into());
            }
        });

        let weak = window.as_weak();
        let link_for_command = link.clone();
        window.on_output_select(move |output_id| {
            send_command(
                weak.clone(),
                link_for_command.clone(),
                CMD_SELECT_OUTPUT,
                &output_id.to_string(),
            );
            if let Some(window) = weak.upgrade() {
                window.set_route("player".into());
            }
        });

        let weak = window.as_weak();
        let link_for_command = link.clone();
        let state = Rc::clone(&snapshot);
        window.on_queue_select(move |key, index| {
            let row = state
                .borrow()
                .queue
                .iter()
                .find(|row| row.stable_key() == key.as_str())
                .cloned();
            if let Some(row) = row {
                if let Some(entry_id) = row.safe_jump_entry_id() {
                    send_command(
                        weak.clone(),
                        link_for_command.clone(),
                        CMD_SKIP_TO_ENTRY,
                        entry_id,
                    );
                } else {
                    send_command(
                        weak.clone(),
                        link_for_command.clone(),
                        CMD_SKIP_TO,
                        &index.to_string(),
                    );
                }
                if let Some(window) = weak.upgrade() {
                    window.set_route("player".into());
                }
            }
        });

        let weak = window.as_weak();
        let link_for_command = link.clone();
        window
            .on_refresh(move || send_command(weak.clone(), link_for_command.clone(), CMD_SYNC, ""));

        window.on_back_clicked({
            let weak = window.as_weak();
            move || {
                if let Some(window) = weak.upgrade() {
                    window.set_route("player".into());
                }
            }
        });
    } else {
        window.set_link_status("Wear Data Layer unavailable".into());
        window.set_status(
            "Launch this app on a paired Wear OS device with Audify installed on the phone.".into(),
        );
    }

    #[cfg(not(target_os = "android"))]
    {
        window.set_link_status("Android Wear Data Layer preview".into());
        window.set_status("Phone connection is available on Wear OS.".into());
    }

    window.run()
}

#[cfg(target_os = "android")]
fn schedule_snapshot(
    window: slint::Weak<WearWindow>,
    link: AndroidWearLink,
    state: Rc<RefCell<WearSnapshot>>,
    selected_feed: Rc<RefCell<Option<String>>>,
    request_initial_sync: bool,
) {
    let (sender, receiver) = mpsc::channel();
    let worker_link = link.clone();
    std::thread::spawn(move || {
        let result = worker_link.snapshot().inspect(|snapshot| {
            if request_initial_sync && snapshot.link == LinkState::Connected && !snapshot.heard {
                let _ = worker_link.send_command(CMD_SYNC, "");
            }
        });
        let _ = sender.send(result);
    });
    poll_snapshot(window, link, state, selected_feed, receiver);
}

#[cfg(target_os = "android")]
fn poll_snapshot(
    window: slint::Weak<WearWindow>,
    link: AndroidWearLink,
    state: Rc<RefCell<WearSnapshot>>,
    selected_feed: Rc<RefCell<Option<String>>>,
    receiver: Receiver<Result<WearSnapshot, String>>,
) {
    slint::Timer::single_shot(Duration::from_millis(80), move || {
        match receiver.try_recv() {
            Ok(Ok(snapshot)) => {
                *state.borrow_mut() = snapshot.clone();
                if let Some(window) = window.upgrade() {
                    sync_snapshot(&window, &snapshot, selected_feed.borrow().as_deref());
                }
                slint::Timer::single_shot(Duration::from_millis(1_500), move || {
                    schedule_snapshot(window, link, state, selected_feed, false)
                });
            }
            Ok(Err(error)) => {
                if let Some(window) = window.upgrade() {
                    window.set_status(error.into());
                }
                slint::Timer::single_shot(Duration::from_millis(4_000), move || {
                    schedule_snapshot(window, link, state, selected_feed, false)
                });
            }
            Err(TryRecvError::Empty) => poll_snapshot(window, link, state, selected_feed, receiver),
            Err(TryRecvError::Disconnected) => {
                if let Some(window) = window.upgrade() {
                    window.set_status("Wear Data Layer polling stopped.".into());
                }
            }
        }
    });
}

#[cfg(target_os = "android")]
fn send_command(
    window: slint::Weak<WearWindow>,
    link: AndroidWearLink,
    command: &str,
    argument: &str,
) {
    let command = command.to_owned();
    let argument = argument.to_owned();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(link.send_command(&command, &argument));
    });
    poll_command(window, receiver);
}

#[cfg(target_os = "android")]
fn poll_command(window: slint::Weak<WearWindow>, receiver: Receiver<Result<(), String>>) {
    slint::Timer::single_shot(Duration::from_millis(80), move || {
        match receiver.try_recv() {
            Ok(Ok(())) => {
                if let Some(window) = window.upgrade() {
                    window.set_status("Command sent to phone".into());
                }
            }
            Ok(Err(error)) => {
                if let Some(window) = window.upgrade() {
                    window.set_status(error.into());
                }
            }
            Err(TryRecvError::Empty) => poll_command(window, receiver),
            Err(TryRecvError::Disconnected) => {
                if let Some(window) = window.upgrade() {
                    window.set_status("Phone command transport stopped.".into());
                }
            }
        }
    });
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    let link = match AndroidWearLink::new(&app) {
        Ok(link) => Some(link),
        Err(error) => {
            eprintln!("Audify Wear: Data Layer initialization failed: {error}");
            None
        }
    };
    slint::android::init(app).expect("Audify Wear Slint Android initialization failed");
    run_wear(link).expect("Audify Wear Rust UI failed");
}

#[cfg(not(target_os = "android"))]
pub fn main() -> Result<(), slint::PlatformError> {
    run_wear(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{LinkState, WearNowPlaying};

    #[test]
    fn time_format_is_watch_sized_and_zero_padded() {
        assert_eq!(format_time(0), "0:00");
        assert_eq!(format_time(65_000), "1:05");
        assert_eq!(format_time(3_661_000), "61:01");
    }

    #[test]
    fn snapshot_model_progress_matches_phone_wall_clock() {
        let now = WearNowPlaying {
            media_id: "local:track".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            album: String::new(),
            playing: true,
            advancing: true,
            position_ms: 30_000,
            position_at_ms: 1_000,
            duration_ms: 120_000,
            speed: 1.0,
            has_previous: false,
            has_next: true,
            liked: false,
            can_like: false,
            shuffle: false,
            repeat_mode: 0,
            queue_entry_id: None,
            current_index: Some(0),
            volume: None,
        };
        let snapshot = WearSnapshot {
            link: LinkState::Connected,
            heard: true,
            now_playing: Some(now),
            queue: vec![],
            queue_current_index: Some(0),
            outputs: vec![],
            podcasts: vec![],
        };
        assert_eq!(
            snapshot.now_playing.as_ref().unwrap().position_at(11_000),
            40_000
        );
    }

    #[test]
    fn watch_seek_targets_clamp_to_track_bounds() {
        assert_eq!(seek_target(10_000, 120_000, -15_000), 0);
        assert_eq!(seek_target(30_000, 120_000, 15_000), 45_000);
        assert_eq!(seek_target(115_000, 120_000, 15_000), 120_000);
    }
}
