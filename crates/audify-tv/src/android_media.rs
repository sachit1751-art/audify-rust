use std::{fs::File, os::fd::FromRawFd};

use audify_core::{Track, TrackId};
use audify_storage::{AudifyDatabase, TrackSource};
use jni::{
    JNIEnv, JavaVM,
    objects::{JObject, JString, JValue},
    sys::jobject,
};
use slint::android::AndroidApp;

const PERMISSION_REQUEST_CODE: i32 = 0x4155;

/// Opens a persisted MediaStore/SAF content URI as a seekable Rust file descriptor.
pub fn open_content_uri(app: &AndroidApp, content_uri: &str) -> Result<File, String> {
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }
        .map_err(|error| format!("Java VM unavailable: {error}"))?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|error| format!("Could not attach audio thread: {error}"))?;
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr() as jobject) };
    let resolver = env
        .call_method(
            &activity,
            "getContentResolver",
            "()Landroid/content/ContentResolver;",
            &[],
        )
        .and_then(|value| value.l())
        .map_err(jni_error)?;
    let uri_string = env.new_string(content_uri).map_err(jni_error)?;
    let uri_string = JObject::from(uri_string);
    let uri = env
        .call_static_method(
            "android/net/Uri",
            "parse",
            "(Ljava/lang/String;)Landroid/net/Uri;",
            &[JValue::Object(&uri_string)],
        )
        .and_then(|value| value.l())
        .map_err(jni_error)?;
    let mode = env.new_string("r").map_err(jni_error)?;
    let mode = JObject::from(mode);
    let descriptor = env
        .call_method(
            &resolver,
            "openFileDescriptor",
            "(Landroid/net/Uri;Ljava/lang/String;)Landroid/os/ParcelFileDescriptor;",
            &[JValue::Object(&uri), JValue::Object(&mode)],
        )
        .and_then(|value| value.l())
        .map_err(jni_error)?;
    if descriptor.is_null() {
        return Err("Android could not open this audio item.".into());
    }
    let fd = env
        .call_method(&descriptor, "detachFd", "()I", &[])
        .and_then(|value| value.i())
        .map_err(jni_error)?;
    if fd < 0 {
        return Err("Android returned an invalid audio file descriptor.".into());
    }
    // SAFETY: ParcelFileDescriptor.detachFd transfers ownership of this open fd to Rust.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// Queries Android MediaStore and upserts local audio metadata and stable content URIs.
/// If permission is missing, this requests it and returns a retryable status.
pub fn scan_local_audio(app: &AndroidApp, database: &AudifyDatabase) -> Result<usize, String> {
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }
        .map_err(|error| format!("Java VM unavailable: {error}"))?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|error| format!("Could not attach scanner thread: {error}"))?;
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr() as jobject) };

    let sdk_version = env
        .get_static_field("android/os/Build$VERSION", "SDK_INT", "I")
        .and_then(|value| value.i())
        .map_err(jni_error)?;
    let permission_name = if sdk_version >= 33 {
        "android.permission.READ_MEDIA_AUDIO"
    } else {
        "android.permission.READ_EXTERNAL_STORAGE"
    };
    let permission = env.new_string(permission_name).map_err(jni_error)?;
    let permission_object = JObject::from(permission);
    let granted = env
        .call_method(
            &activity,
            "checkSelfPermission",
            "(Ljava/lang/String;)I",
            &[JValue::Object(&permission_object)],
        )
        .and_then(|value| value.i())
        .map_err(jni_error)?;
    if granted != 0 {
        let permissions = env
            .new_object_array(1, "java/lang/String", JObject::null())
            .map_err(jni_error)?;
        env.set_object_array_element(&permissions, 0, &permission_object)
            .map_err(jni_error)?;
        env.call_method(
            &activity,
            "requestPermissions",
            "([Ljava/lang/String;I)V",
            &[
                JValue::Object(&permissions),
                JValue::Int(PERMISSION_REQUEST_CODE),
            ],
        )
        .map_err(jni_error)?;
        return Err("Audio permission requested. Grant it, then tap Scan device again.".into());
    }

    let resolver = env
        .call_method(
            &activity,
            "getContentResolver",
            "()Landroid/content/ContentResolver;",
            &[],
        )
        .and_then(|value| value.l())
        .map_err(jni_error)?;
    let collection_uri = env
        .get_static_field(
            "android/provider/MediaStore$Audio$Media",
            "EXTERNAL_CONTENT_URI",
            "Landroid/net/Uri;",
        )
        .and_then(|value| value.l())
        .map_err(jni_error)?;
    let projection_names = ["_id", "title", "artist", "album", "duration", "date_added"];
    let projection = env
        .new_object_array(
            projection_names.len() as i32,
            "java/lang/String",
            JObject::null(),
        )
        .map_err(jni_error)?;
    for (index, name) in projection_names.iter().enumerate() {
        let value = env.new_string(name).map_err(jni_error)?;
        let value = JObject::from(value);
        env.set_object_array_element(&projection, index as i32, &value)
            .map_err(jni_error)?;
    }
    let sort_order = env
        .new_string("title COLLATE NOCASE ASC")
        .map_err(jni_error)?;
    let sort_order = JObject::from(sort_order);
    let cursor = env
        .call_method(
            &resolver,
            "query",
            "(Landroid/net/Uri;[Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;Ljava/lang/String;)Landroid/database/Cursor;",
            &[
                JValue::Object(&collection_uri),
                JValue::Object(&projection),
                JValue::Object(&JObject::null()),
                JValue::Object(&JObject::null()),
                JValue::Object(&sort_order),
            ],
        )
        .and_then(|value| value.l())
        .map_err(jni_error)?;
    if cursor.is_null() {
        return Err("MediaStore returned no audio cursor.".into());
    }

    let result = scan_cursor(&mut env, &cursor, database);
    let _ = env.call_method(&cursor, "close", "()V", &[]);
    result
}

fn scan_cursor(
    env: &mut JNIEnv<'_>,
    cursor: &JObject<'_>,
    database: &AudifyDatabase,
) -> Result<usize, String> {
    let id_column = column_index(env, cursor, "_id")?;
    let title_column = column_index(env, cursor, "title")?;
    let artist_column = column_index(env, cursor, "artist")?;
    let album_column = column_index(env, cursor, "album")?;
    let duration_column = column_index(env, cursor, "duration")?;
    let date_added_column = column_index(env, cursor, "date_added")?;
    let mut scanned = 0;

    loop {
        let has_next = env
            .call_method(cursor, "moveToNext", "()Z", &[])
            .and_then(|value| value.z())
            .map_err(jni_error)?;
        if !has_next {
            break;
        }
        let media_id = env
            .call_method(cursor, "getLong", "(I)J", &[JValue::Int(id_column)])
            .and_then(|value| value.j())
            .map_err(jni_error)?;
        if media_id < 0 {
            continue;
        }
        let title = string_column(env, cursor, title_column)?;
        if title.trim().is_empty() {
            continue;
        }
        let artist = string_column(env, cursor, artist_column)?;
        let album = string_column(env, cursor, album_column)?;
        let duration = env
            .call_method(cursor, "getLong", "(I)J", &[JValue::Int(duration_column)])
            .and_then(|value| value.j())
            .map_err(jni_error)?;
        let date_added = env
            .call_method(cursor, "getLong", "(I)J", &[JValue::Int(date_added_column)])
            .and_then(|value| value.j())
            .map_err(jni_error)?;
        let track_id = TrackId(format!("local:media:{media_id}"));
        let track = Track {
            id: track_id.clone(),
            title,
            artist,
            album: (!album.trim().is_empty()).then_some(album),
            duration_ms: (duration >= 0).then_some(duration as u64),
            artwork_url: None,
        };
        database
            .save_track(&track)
            .map_err(|error| format!("Could not save media metadata: {error:?}"))?;
        if date_added > 0 {
            database
                .save_track_added_at(&track_id, date_added as u64)
                .map_err(|error| format!("Could not save media added timestamp: {error:?}"))?;
        }
        database
            .save_track_source(&TrackSource {
                track_id,
                uri: format!("content://media/external/audio/media/{media_id}"),
                source_type: "content_uri".into(),
            })
            .map_err(|error| format!("Could not save media source: {error:?}"))?;
        scanned += 1;
    }
    Ok(scanned)
}

fn column_index(env: &mut JNIEnv<'_>, cursor: &JObject<'_>, name: &str) -> Result<i32, String> {
    let name = env.new_string(name).map_err(jni_error)?;
    let name = JObject::from(name);
    env.call_method(
        cursor,
        "getColumnIndexOrThrow",
        "(Ljava/lang/String;)I",
        &[JValue::Object(&name)],
    )
    .and_then(|value| value.i())
    .map_err(jni_error)
}

fn string_column(
    env: &mut JNIEnv<'_>,
    cursor: &JObject<'_>,
    column: i32,
) -> Result<String, String> {
    let value = env
        .call_method(
            cursor,
            "getString",
            "(I)Ljava/lang/String;",
            &[JValue::Int(column)],
        )
        .and_then(|value| value.l())
        .map_err(jni_error)?;
    if value.is_null() {
        return Ok(String::new());
    }
    env.get_string(&JString::from(value))
        .map(|value| value.to_string_lossy().into_owned())
        .map_err(jni_error)
}

fn jni_error(error: jni::errors::Error) -> String {
    format!("Android MediaStore JNI error: {error}")
}
