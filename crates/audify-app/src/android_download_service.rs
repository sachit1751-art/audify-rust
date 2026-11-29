use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JClass, JObject, JValue},
};
use slint::android::AndroidApp;
use std::sync::{Arc, Mutex, OnceLock, atomic::AtomicBool};

static ACTIVE_CANCEL: OnceLock<Mutex<Option<Arc<AtomicBool>>>> = OnceLock::new();

/// Narrow Android foreground-service adapter. Download queue, transfer state,
/// progress and cancellation policy remain owned by the Rust app.
pub struct AndroidDownloadService {
    vm: JavaVM,
    context: GlobalRef,
    activity: GlobalRef,
    notification_permission_requested: Mutex<bool>,
}

impl AndroidDownloadService {
    pub fn new(app: &AndroidApp) -> Result<Self, String> {
        let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }
            .map_err(|error| format!("Android Java VM unavailable: {error}"))?;
        let mut env = vm
            .attach_current_thread()
            .map_err(|error| format!("Could not attach download-service thread: {error}"))?;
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
            notification_permission_requested: Mutex::new(false),
        })
    }

    pub fn start(&self, title: &str, cancel: Arc<AtomicBool>) -> Result<(), String> {
        self.set_cancel_token(Some(cancel));
        let mut env = self
            .vm
            .attach_current_thread()
            .map_err(|error| format!("Could not attach download start thread: {error}"))?;
        self.request_notification_permission(&mut env)?;
        let title = env.new_string(title).map_err(jni_error)?;
        env.call_static_method(
            "com/music/audify/platform/RustDownloadService",
            "start",
            "(Landroid/content/Context;Ljava/lang/String;)V",
            &[
                JValue::Object(self.context.as_obj()),
                JValue::Object(&title),
            ],
        )
        .map_err(jni_error)?;
        Ok(())
    }

    pub fn update(&self, title: &str, downloaded: u64, total: Option<u64>) -> Result<(), String> {
        let mut env = self
            .vm
            .attach_current_thread()
            .map_err(|error| format!("Could not attach download update thread: {error}"))?;
        let title = env.new_string(title).map_err(jni_error)?;
        let downloaded = downloaded.min(i64::MAX as u64) as i64;
        let total = total.map_or(-1, |value| value.min(i64::MAX as u64) as i64);
        env.call_static_method(
            "com/music/audify/platform/RustDownloadService",
            "update",
            "(Landroid/content/Context;Ljava/lang/String;JJ)V",
            &[
                JValue::Object(self.context.as_obj()),
                JValue::Object(&title),
                JValue::Long(downloaded),
                JValue::Long(total),
            ],
        )
        .map_err(jni_error)?;
        Ok(())
    }

    pub fn stop(&self) -> Result<(), String> {
        self.set_cancel_token(None);
        let mut env = self
            .vm
            .attach_current_thread()
            .map_err(|error| format!("Could not attach download stop thread: {error}"))?;
        env.call_static_method(
            "com/music/audify/platform/RustDownloadService",
            "stop",
            "(Landroid/content/Context;)V",
            &[JValue::Object(self.context.as_obj())],
        )
        .map_err(jni_error)?;
        Ok(())
    }

    fn set_cancel_token(&self, token: Option<Arc<AtomicBool>>) {
        let slot = ACTIVE_CANCEL.get_or_init(|| Mutex::new(None));
        if let Ok(mut active) = slot.lock() {
            *active = token;
        }
    }

    fn request_notification_permission(&self, env: &mut JNIEnv<'_>) -> Result<(), String> {
        let sdk = env
            .get_static_field("android/os/Build$VERSION", "SDK_INT", "I")
            .and_then(|value| value.i())
            .map_err(jni_error)?;
        if sdk < 33 {
            return Ok(());
        }
        let mut requested = self
            .notification_permission_requested
            .lock()
            .map_err(|_| "notification permission state is poisoned".to_owned())?;
        if *requested {
            return Ok(());
        }
        *requested = true;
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
            &[JValue::Object(&permissions), JValue::Int(0x4157)],
        )
        .map_err(jni_error)?;
        Ok(())
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_music_audify_platform_RustDownloadService_onNativeDownloadCancel(
    _env: JNIEnv,
    _class: JClass,
) {
    if let Some(slot) = ACTIVE_CANCEL.get()
        && let Ok(active) = slot.lock()
        && let Some(cancel) = active.as_ref()
    {
        cancel.store(true, std::sync::atomic::Ordering::Release);
    }
}

fn jni_error(error: jni::errors::Error) -> String {
    format!("Android download-service JNI error: {error}")
}
