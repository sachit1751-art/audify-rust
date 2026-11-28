pub use audify_core::{AppDestination, AppNavigator, AppRoute, AppTab, BackAction};
pub use audify_playback::PlaybackSession;
use slint::ComponentHandle;

slint::include_modules!();

fn run_ui() -> Result<(), slint::PlatformError> {
    let window = MainWindow::new()?;
    let weak = window.as_weak();

    window.on_play_clicked(move || {
        if let Some(window) = weak.upgrade() {
            let next = !window.get_playing();
            window.set_playing(next);
        }
    });

    window.on_library_clicked(|| {
        // The library route is wired when the Rust navigation/domain slice lands.
    });

    window.run()
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    slint::android::init(app).expect("failed to initialize Slint Android backend");
    run_ui().expect("Audify Rust UI failed");
}

#[cfg(not(target_os = "android"))]
pub fn main() -> Result<(), slint::PlatformError> {
    run_ui()
}
