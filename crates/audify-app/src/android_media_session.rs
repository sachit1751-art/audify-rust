use audify_runtime::AppViewState;
use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JClass, JObject, JString, JValue},
    sys::jlong,
};
use slint::android::AndroidApp;
use std::cell::Cell;
use std::sync::{
    Mutex, OnceLock,
    mpsc::{self, Receiver, Sender},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaCommand {
    Play,
    Pause,
    Next,
    Previous,
    SeekTo(u64),
    FocusLoss,
    FocusLossTransient,
    FocusDuck,
    FocusGain,
    Noisy,
}

static MEDIA_COMMAND_SENDER: OnceLock<Mutex<Option<Sender<MediaCommand>>>> = OnceLock::new();

pub fn install_command_channel() -> Receiver<MediaCommand> {
    let (sender, receiver) = mpsc::channel();
    let slot = MEDIA_COMMAND_SENDER.get_or_init(|| Mutex::new(None));
    if let Ok(mut current) = slot.lock() {
        *current = Some(sender);
    }
    receiver
}

/// Framework-facing MediaSession/foreground-service adapter. Rust remains the
/// playback owner; the Android service only publishes state and forwards input.
pub struct AndroidMediaSession {
    vm: JavaVM,
    context: GlobalRef,
    activity: GlobalRef,
    notification_permission_requested: Cell<bool>,
}

impl AndroidMediaSession {
    pub fn new(app: &AndroidApp) -> Result<Self, String> {
        let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }
            .map_err(|error| format!("Android Java VM unavailable: {error}"))?;
        let mut env = vm
            .attach_current_thread()
            .map_err(|error| format!("Could not attach media-session thread: {error}"))?;
        let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
        let context = env
            .call_method(
                &activity,
                "getApplicationContext",
                "()Landroid/content/Context;",
                &[],
            )
            .and_then(|value| value.l())
            .map_err(jni_error)?;
        let context = env.new_global_ref(context).map_err(jni_error)?;
        let activity = env.new_global_ref(activity).map_err(jni_error)?;
        drop(env);
        Ok(Self {
            vm,
            context,
            activity,
            notification_permission_requested: Cell::new(false),
        })
    }

    pub fn update(&self, state: &AppViewState) -> Result<(), String> {
        let Some(track) = state.current_track.as_ref() else {
            return self.stop();
        };
        let mut env = self
            .vm
            .attach_current_thread()
            .map_err(|error| format!("Could not attach media-session update thread: {error}"))?;
        if let Err(error) = self.request_notification_permission(&mut env) {
            eprintln!("Audify: notification permission prompt unavailable: {error}");
        }
        let title = env.new_string(track.title.as_str()).map_err(jni_error)?;
        let artist = env.new_string(track.artist.as_str()).map_err(jni_error)?;
        let album = env
            .new_string(track.album.as_deref().unwrap_or_default())
            .map_err(jni_error)?;
        let duration = track.duration_ms.unwrap_or_default().min(i64::MAX as u64) as i64;
        let position = state.position_ms.min(i64::MAX as u64) as i64;
        env.call_static_method(
            "com/music/audify/platform/RustPlaybackService",
            "update",
            "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;JJZ)V",
            &[
                JValue::Object(self.context.as_obj()),
                JValue::Object(&title),
                JValue::Object(&artist),
                JValue::Object(&album),
                JValue::Long(duration),
                JValue::Long(position),
                JValue::Bool(state.is_playing.into()),
            ],
        )
        .map_err(jni_error)?;
        Ok(())
    }

    fn request_notification_permission(&self, env: &mut JNIEnv<'_>) -> Result<(), String> {
        let sdk = env
            .get_static_field("android/os/Build$VERSION", "SDK_INT", "I")
            .and_then(|value| value.i())
            .map_err(jni_error)?;
        if sdk < 33 || self.notification_permission_requested.replace(true) {
            return Ok(());
        }
        let permission = env
            .new_string("android.permission.POST_NOTIFICATIONS")
            .map_err(jni_error)?;
        let permission_object = JObject::from(permission);
        let granted = env
            .call_method(
                self.activity.as_obj(),
                "checkSelfPermission",
                "(Ljava/lang/String;)I",
                &[JValue::Object(&permission_object)],
            )
            .and_then(|value| value.i())
            .map_err(jni_error)?;
        if granted == 0 {
            return Ok(());
        }
        let permissions = env
            .new_object_array(1, "java/lang/String", JObject::null())
            .map_err(jni_error)?;
        env.set_object_array_element(&permissions, 0, &permission_object)
            .map_err(jni_error)?;
        env.call_method(
            self.activity.as_obj(),
            "requestPermissions",
            "([Ljava/lang/String;I)V",
            &[JValue::Object(&permissions), JValue::Int(0x4156)],
        )
        .map_err(jni_error)?;
        Ok(())
    }

    pub fn stop(&self) -> Result<(), String> {
        let mut env = self
            .vm
            .attach_current_thread()
            .map_err(|error| format!("Could not attach media-session stop thread: {error}"))?;
        env.call_static_method(
            "com/music/audify/platform/RustPlaybackService",
            "stop",
            "(Landroid/content/Context;)V",
            &[JValue::Object(self.context.as_obj())],
        )
        .map_err(jni_error)?;
        Ok(())
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_music_audify_platform_RustPlaybackService_onNativeMediaCommand(
    mut env: JNIEnv,
    _class: JClass,
    command: JString,
    argument: jlong,
) {
    let command = match env.get_string(&command) {
        Ok(command) => command.to_string_lossy().into_owned(),
        Err(_) => return,
    };
    let command = match command.as_str() {
        "play" => MediaCommand::Play,
        "pause" => MediaCommand::Pause,
        "next" => MediaCommand::Next,
        "previous" => MediaCommand::Previous,
        "seek" => MediaCommand::SeekTo(argument.max(0) as u64),
        "focus_loss" => MediaCommand::FocusLoss,
        "focus_loss_transient" => MediaCommand::FocusLossTransient,
        "focus_duck" => MediaCommand::FocusDuck,
        "focus_gain" => MediaCommand::FocusGain,
        "noisy" => MediaCommand::Noisy,
        _ => return,
    };
    if let Some(slot) = MEDIA_COMMAND_SENDER.get()
        && let Ok(sender) = slot.lock()
        && let Some(sender) = sender.as_ref()
    {
        let _ = sender.send(command);
    }
}

fn jni_error(error: jni::errors::Error) -> String {
    format!("Android media-session JNI error: {error}")
}
