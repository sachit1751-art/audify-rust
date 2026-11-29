use crate::protocol::*;
use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JObject, JString, JValue},
    sys::jobject,
};
use slint::android::AndroidApp;
use std::sync::{Arc, Mutex};

/// Thin Google Play Services Data Layer transport. It contains no watch UI or
/// playback policy; Rust owns snapshot interpretation and command semantics.
#[derive(Clone)]
pub struct AndroidWearLink {
    vm: Arc<JavaVM>,
    context: Arc<GlobalRef>,
    phone_node: Arc<Mutex<Option<String>>>,
}

impl AndroidWearLink {
    pub fn new(app: &AndroidApp) -> Result<Self, String> {
        let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }
            .map_err(|error| format!("Android Java VM unavailable: {error}"))?;
        let mut env = vm
            .attach_current_thread()
            .map_err(|error| format!("Could not attach Wear Data Layer thread: {error}"))?;
        let activity = unsafe { JObject::from_raw(app.activity_as_ptr() as jobject) };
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
        drop(env);
        Ok(Self {
            vm: Arc::new(vm),
            context: Arc::new(context),
            phone_node: Arc::new(Mutex::new(None)),
        })
    }

    pub fn snapshot(&self) -> Result<WearSnapshot, String> {
        let mut env = self
            .vm
            .attach_current_thread()
            .map_err(|error| format!("Could not attach Wear snapshot thread: {error}"))?;
        let node = self.find_phone(&mut env).ok();
        let now_map = self.read_data_map(&mut env, PATH_NOW_PLAYING)?;
        let queue_map = self.read_data_map(&mut env, PATH_QUEUE)?;
        let output_map = self.read_data_map(&mut env, PATH_OUTPUTS)?;
        let podcast_map = self.read_data_map(&mut env, PATH_PODCASTS)?;
        let now_playing = match now_map.as_ref() {
            Some(map) => parse_now_playing(&mut env, map)?,
            None => None,
        };
        let queue = queue_map
            .as_ref()
            .map(|map| parse_queue(&mut env, map))
            .transpose()?
            .unwrap_or_default();
        let queue_current_index = queue_map
            .as_ref()
            .map(|map| map_int(&mut env, map, KEY_CURRENT_INDEX, -1))
            .transpose()?
            .filter(|index| *index >= 0)
            .map(|index| index as usize);
        let outputs = output_map
            .as_ref()
            .map(|map| parse_outputs(&mut env, map))
            .transpose()?
            .unwrap_or_default();
        let podcasts = podcast_map
            .as_ref()
            .map(|map| parse_podcasts(&mut env, map))
            .transpose()?
            .unwrap_or_default();
        Ok(WearSnapshot {
            link: if node.is_some() {
                LinkState::Connected
            } else {
                LinkState::NoPhone
            },
            heard: now_map.is_some(),
            now_playing,
            queue,
            queue_current_index,
            outputs,
            podcasts,
        })
    }

    pub fn send_command(&self, command: &str, argument: &str) -> Result<(), String> {
        let path =
            command_path(command).ok_or_else(|| format!("Unsupported watch command: {command}"))?;
        let mut env = self
            .vm
            .attach_current_thread()
            .map_err(|error| format!("Could not attach Wear command thread: {error}"))?;
        let node = self.find_phone(&mut env)?;
        let client = env
            .call_static_method(
                "com/google/android/gms/wearable/Wearable",
                "getMessageClient",
                "(Landroid/content/Context;)Lcom/google/android/gms/wearable/MessageClient;",
                &[JValue::Object(self.context.as_obj())],
            )
            .and_then(|value| value.l())
            .map_err(jni_error)?;
        let node = env.new_string(node).map_err(jni_error)?;
        let path = env.new_string(path).map_err(jni_error)?;
        let payload = env
            .byte_array_from_slice(argument.as_bytes())
            .map_err(jni_error)?;
        let task = env
            .call_method(
                &client,
                "sendMessage",
                "(Ljava/lang/String;Ljava/lang/String;[B)Lcom/google/android/gms/tasks/Task;",
                &[
                    JValue::Object(&node),
                    JValue::Object(&path),
                    JValue::Object(&payload),
                ],
            )
            .and_then(|value| value.l())
            .map_err(jni_error)?;
        if let Err(error) = await_task(&mut env, &task) {
            if let Ok(mut cached) = self.phone_node.lock() {
                *cached = None;
            }
            return Err(error);
        }
        Ok(())
    }

    fn find_phone(&self, env: &mut JNIEnv<'_>) -> Result<String, String> {
        let client = env
            .call_static_method(
                "com/google/android/gms/wearable/Wearable",
                "getCapabilityClient",
                "(Landroid/content/Context;)Lcom/google/android/gms/wearable/CapabilityClient;",
                &[JValue::Object(self.context.as_obj())],
            )
            .and_then(|value| value.l())
            .map_err(jni_error)?;
        let capability = env.new_string(CAPABILITY_PHONE).map_err(jni_error)?;
        let task = env
            .call_method(
                &client,
                "getCapability",
                "(Ljava/lang/String;I)Lcom/google/android/gms/tasks/Task;",
                &[JValue::Object(&capability), JValue::Int(1)],
            )
            .and_then(|value| value.l())
            .map_err(jni_error)?;
        let info = await_task(env, &task)?;
        let nodes = env
            .call_method(&info, "getNodes", "()Ljava/util/Set;", &[])
            .and_then(|value| value.l())
            .map_err(jni_error)?;
        let iterator = env
            .call_method(&nodes, "iterator", "()Ljava/util/Iterator;", &[])
            .and_then(|value| value.l())
            .map_err(jni_error)?;
        let mut fallback = None;
        while env
            .call_method(&iterator, "hasNext", "()Z", &[])
            .and_then(|value| value.z())
            .map_err(jni_error)?
        {
            let node = env
                .call_method(&iterator, "next", "()Ljava/lang/Object;", &[])
                .and_then(|value| value.l())
                .map_err(jni_error)?;
            let id = env
                .call_method(&node, "getId", "()Ljava/lang/String;", &[])
                .and_then(|value| value.l())
                .map_err(jni_error)?;
            let id = env
                .get_string(&JString::from(id))
                .map_err(jni_error)?
                .to_string_lossy()
                .into_owned();
            let nearby = env
                .call_method(&node, "isNearby", "()Z", &[])
                .and_then(|value| value.z())
                .map_err(jni_error)?;
            if nearby {
                *self
                    .phone_node
                    .lock()
                    .map_err(|_| "Phone-node lock poisoned")? = Some(id.clone());
                return Ok(id);
            }
            fallback.get_or_insert(id);
        }
        let id = fallback.ok_or_else(|| "No reachable Audify phone was found".to_owned())?;
        *self
            .phone_node
            .lock()
            .map_err(|_| "Phone-node lock poisoned")? = Some(id.clone());
        Ok(id)
    }

    fn read_data_map<'local>(
        &self,
        env: &mut JNIEnv<'local>,
        path: &str,
    ) -> Result<Option<JObject<'local>>, String> {
        let client = env
            .call_static_method(
                "com/google/android/gms/wearable/Wearable",
                "getDataClient",
                "(Landroid/content/Context;)Lcom/google/android/gms/wearable/DataClient;",
                &[JValue::Object(self.context.as_obj())],
            )
            .and_then(|value| value.l())
            .map_err(jni_error)?;
        let uri_text = env
            .new_string(format!("wear://*/{path}"))
            .map_err(jni_error)?;
        let uri = env
            .call_static_method(
                "android/net/Uri",
                "parse",
                "(Ljava/lang/String;)Landroid/net/Uri;",
                &[JValue::Object(&uri_text)],
            )
            .and_then(|value| value.l())
            .map_err(jni_error)?;
        let task = env
            .call_method(
                &client,
                "getDataItems",
                "(Landroid/net/Uri;)Lcom/google/android/gms/tasks/Task;",
                &[JValue::Object(&uri)],
            )
            .and_then(|value| value.l())
            .map_err(jni_error)?;
        let items = await_task(env, &task)?;
        let count = env
            .call_method(&items, "getCount", "()I", &[])
            .and_then(|value| value.i())
            .map_err(jni_error)?;
        let mut found = None;
        for index in 0..count {
            let item = env
                .call_method(
                    &items,
                    "get",
                    "(I)Ljava/lang/Object;",
                    &[JValue::Int(index)],
                )
                .and_then(|value| value.l())
                .map_err(jni_error)?;
            let data_uri = env
                .call_method(&item, "getUri", "()Landroid/net/Uri;", &[])
                .and_then(|value| value.l())
                .map_err(jni_error)?;
            let item_path = env
                .call_method(&data_uri, "getPath", "()Ljava/lang/String;", &[])
                .and_then(|value| value.l())
                .map_err(jni_error)?;
            let item_path = env
                .get_string(&JString::from(item_path))
                .map_err(jni_error)?
                .to_string_lossy()
                .into_owned();
            if item_path != path {
                continue;
            }
            let map_item = env.call_static_method(
                "com/google/android/gms/wearable/DataMapItem", "fromDataItem",
                "(Lcom/google/android/gms/wearable/DataItem;)Lcom/google/android/gms/wearable/DataMapItem;",
                &[JValue::Object(&item)],
            ).and_then(|value| value.l()).map_err(jni_error)?;
            let map = env
                .call_method(
                    &map_item,
                    "getDataMap",
                    "()Lcom/google/android/gms/wearable/DataMap;",
                    &[],
                )
                .and_then(|value| value.l())
                .map_err(jni_error)?;
            found = Some(env.new_local_ref(map).map_err(jni_error)?);
            break;
        }
        let _ = env.call_method(&items, "release", "()V", &[]);
        Ok(found)
    }
}

fn await_task<'local>(
    env: &mut JNIEnv<'local>,
    task: &JObject<'local>,
) -> Result<JObject<'local>, String> {
    let seconds = env
        .get_static_field(
            "java/util/concurrent/TimeUnit",
            "SECONDS",
            "Ljava/util/concurrent/TimeUnit;",
        )
        .and_then(|value| value.l())
        .map_err(jni_error)?;
    env.call_static_method(
        "com/google/android/gms/tasks/Tasks",
        "await",
        "(Lcom/google/android/gms/tasks/Task;JLjava/util/concurrent/TimeUnit;)Ljava/lang/Object;",
        &[
            JValue::Object(task),
            JValue::Long(8),
            JValue::Object(&seconds),
        ],
    )
    .and_then(|value| value.l())
    .map_err(jni_error)
}

fn parse_now_playing(
    env: &mut JNIEnv<'_>,
    map: &JObject<'_>,
) -> Result<Option<WearNowPlaying>, String> {
    if !map_bool(env, map, KEY_HAS_TRACK, false)? {
        return Ok(None);
    }
    let volume_max = map_int(env, map, KEY_VOLUME_MAX, 0)?;
    let volume_level = map_int(env, map, KEY_VOLUME, 0)?;
    Ok(Some(WearNowPlaying {
        media_id: map_string(env, map, KEY_MEDIA_ID)?,
        title: map_string(env, map, KEY_TITLE)?,
        artist: map_string(env, map, KEY_ARTIST)?,
        album: map_string(env, map, KEY_ALBUM)?,
        playing: map_bool(env, map, KEY_PLAYING, false)?,
        advancing: map_bool(env, map, KEY_ADVANCING, false)?,
        position_ms: map_long(env, map, KEY_POSITION_MS, 0)?.max(0) as u64,
        position_at_ms: map_long(env, map, KEY_POSITION_AT, 0)?.max(0) as u64,
        duration_ms: map_long(env, map, KEY_DURATION_MS, 0)?.max(0) as u64,
        speed: map_float(env, map, KEY_SPEED, 1.0)?,
        has_previous: map_bool(env, map, KEY_HAS_PREVIOUS, false)?,
        has_next: map_bool(env, map, KEY_HAS_NEXT, false)?,
        liked: map_bool(env, map, KEY_LIKED, false)?,
        can_like: map_bool(env, map, KEY_CAN_LIKE, false)?,
        shuffle: map_bool(env, map, KEY_SHUFFLE, false)?,
        repeat_mode: map_int(env, map, KEY_REPEAT, 0)?,
        queue_entry_id: map_optional_string(env, map, KEY_CURRENT_ENTRY_ID)?,
        current_index: if map_contains_key(env, map, KEY_CURRENT_INDEX)? {
            Some(map_int(env, map, KEY_CURRENT_INDEX, -1)?)
        } else {
            None
        },
        volume: (volume_max > 0).then_some((volume_level, volume_max)),
    }))
}

fn parse_queue(env: &mut JNIEnv<'_>, map: &JObject<'_>) -> Result<Vec<WearQueueRow>, String> {
    let key = env.new_string(KEY_ITEMS).map_err(jni_error)?;
    let list = env
        .call_method(
            map,
            "getDataMapArrayList",
            "(Ljava/lang/String;)Ljava/util/ArrayList;",
            &[JValue::Object(&key)],
        )
        .and_then(|value| value.l())
        .map_err(jni_error)?;
    if list.is_null() {
        return Ok(Vec::new());
    }
    let size = env
        .call_method(&list, "size", "()I", &[])
        .and_then(|value| value.i())
        .map_err(jni_error)?;
    let mut rows = Vec::with_capacity(size.max(0) as usize);
    for index in 0..size {
        let row = env
            .call_method(&list, "get", "(I)Ljava/lang/Object;", &[JValue::Int(index)])
            .and_then(|value| value.l())
            .map_err(jni_error)?;
        rows.push(WearQueueRow {
            index: map_int(env, &row, KEY_INDEX, index)?.max(0) as usize,
            title: map_string(env, &row, KEY_TITLE)?,
            artist: map_string(env, &row, KEY_ARTIST)?,
            queue_entry_id: map_optional_string(env, &row, KEY_QUEUE_ENTRY_ID)?,
            queue_entry_id_unique: map_bool(env, &row, KEY_QUEUE_ENTRY_ID_UNIQUE, false)?,
        });
    }
    Ok(rows)
}

fn parse_outputs(env: &mut JNIEnv<'_>, map: &JObject<'_>) -> Result<Vec<WearPhoneOutput>, String> {
    let key = env.new_string(KEY_OUTPUTS).map_err(jni_error)?;
    let list = env
        .call_method(
            map,
            "getDataMapArrayList",
            "(Ljava/lang/String;)Ljava/util/ArrayList;",
            &[JValue::Object(&key)],
        )
        .and_then(|value| value.l())
        .map_err(jni_error)?;
    if list.is_null() {
        return Ok(Vec::new());
    }
    let size = env
        .call_method(&list, "size", "()I", &[])
        .and_then(|value| value.i())
        .map_err(jni_error)?;
    let mut outputs = Vec::with_capacity(size.max(0) as usize);
    for index in 0..size {
        let row = env
            .call_method(&list, "get", "(I)Ljava/lang/Object;", &[JValue::Int(index)])
            .and_then(|value| value.l())
            .map_err(jni_error)?;
        outputs.push(WearPhoneOutput {
            id: map_int(env, &row, KEY_OUTPUT_ID, index)?,
            name: map_string(env, &row, KEY_OUTPUT_NAME)?,
            kind: map_string(env, &row, KEY_OUTPUT_KIND)?,
            active: map_bool(env, &row, KEY_OUTPUT_ACTIVE, false)?,
        });
    }
    Ok(outputs)
}

fn parse_podcasts(env: &mut JNIEnv<'_>, map: &JObject<'_>) -> Result<Vec<WearPodcastShow>, String> {
    let key = env.new_string(KEY_PODCAST_SHOWS).map_err(jni_error)?;
    let list = env
        .call_method(
            map,
            "getDataMapArrayList",
            "(Ljava/lang/String;)Ljava/util/ArrayList;",
            &[JValue::Object(&key)],
        )
        .and_then(|value| value.l())
        .map_err(jni_error)?;
    if list.is_null() {
        return Ok(Vec::new());
    }
    let size = env
        .call_method(&list, "size", "()I", &[])
        .and_then(|value| value.i())
        .map_err(jni_error)?;
    let mut shows = Vec::with_capacity(size.max(0) as usize);
    for index in 0..size {
        let show = env
            .call_method(&list, "get", "(I)Ljava/lang/Object;", &[JValue::Int(index)])
            .and_then(|value| value.l())
            .map_err(jni_error)?;
        let feed_id = map_string(env, &show, KEY_PODCAST_FEED_ID)?;
        let episode_key = env.new_string(KEY_PODCAST_EPISODES).map_err(jni_error)?;
        let episodes_list = env
            .call_method(
                &show,
                "getDataMapArrayList",
                "(Ljava/lang/String;)Ljava/util/ArrayList;",
                &[JValue::Object(&episode_key)],
            )
            .and_then(|value| value.l())
            .map_err(jni_error)?;
        let mut episodes = Vec::new();
        if !episodes_list.is_null() {
            let episode_count = env
                .call_method(&episodes_list, "size", "()I", &[])
                .and_then(|value| value.i())
                .map_err(jni_error)?;
            for episode_index in 0..episode_count {
                let episode = env
                    .call_method(
                        &episodes_list,
                        "get",
                        "(I)Ljava/lang/Object;",
                        &[JValue::Int(episode_index)],
                    )
                    .and_then(|value| value.l())
                    .map_err(jni_error)?;
                episodes.push(WearPodcastEpisode {
                    feed_id: feed_id.clone(),
                    episode_id: map_string(env, &episode, KEY_PODCAST_EPISODE_ID)?,
                    title: map_string(env, &episode, KEY_PODCAST_EPISODE_TITLE)?,
                    published: map_string(env, &episode, KEY_PODCAST_PUBLISHED)?,
                    duration_ms: map_long(env, &episode, KEY_PODCAST_DURATION_MS, 0)?.max(0) as u64,
                    position_ms: map_long(env, &episode, KEY_PODCAST_POSITION_MS, 0)?.max(0) as u64,
                    completed: map_bool(env, &episode, KEY_PODCAST_COMPLETED, false)?,
                });
            }
        }
        shows.push(WearPodcastShow {
            feed_id,
            title: map_string(env, &show, KEY_PODCAST_SHOW_TITLE)?,
            description: map_string(env, &show, KEY_PODCAST_DESCRIPTION)?,
            category: map_string(env, &show, KEY_PODCAST_CATEGORY)?,
            episodes,
        });
    }
    Ok(shows)
}

fn map_string(env: &mut JNIEnv<'_>, map: &JObject<'_>, key: &str) -> Result<String, String> {
    Ok(map_optional_string(env, map, key)?.unwrap_or_default())
}

fn map_contains_key(env: &mut JNIEnv<'_>, map: &JObject<'_>, key: &str) -> Result<bool, String> {
    let key = env.new_string(key).map_err(jni_error)?;
    env.call_method(
        map,
        "containsKey",
        "(Ljava/lang/String;)Z",
        &[JValue::Object(&key)],
    )
    .and_then(|value| value.z())
    .map_err(jni_error)
}

fn map_optional_string(
    env: &mut JNIEnv<'_>,
    map: &JObject<'_>,
    key: &str,
) -> Result<Option<String>, String> {
    let key = env.new_string(key).map_err(jni_error)?;
    let value = env
        .call_method(
            map,
            "getString",
            "(Ljava/lang/String;)Ljava/lang/String;",
            &[JValue::Object(&key)],
        )
        .and_then(|value| value.l())
        .map_err(jni_error)?;
    if value.is_null() {
        return Ok(None);
    }
    env.get_string(&JString::from(value))
        .map(|value| Some(value.to_string_lossy().into_owned()))
        .map_err(jni_error)
}

fn map_bool(
    env: &mut JNIEnv<'_>,
    map: &JObject<'_>,
    key: &str,
    default: bool,
) -> Result<bool, String> {
    let key = env.new_string(key).map_err(jni_error)?;
    env.call_method(
        map,
        "getBoolean",
        "(Ljava/lang/String;Z)Z",
        &[JValue::Object(&key), JValue::Bool(default.into())],
    )
    .and_then(|value| value.z())
    .map_err(jni_error)
}

fn map_int(
    env: &mut JNIEnv<'_>,
    map: &JObject<'_>,
    key: &str,
    default: i32,
) -> Result<i32, String> {
    let key = env.new_string(key).map_err(jni_error)?;
    env.call_method(
        map,
        "getInt",
        "(Ljava/lang/String;I)I",
        &[JValue::Object(&key), JValue::Int(default)],
    )
    .and_then(|value| value.i())
    .map_err(jni_error)
}

fn map_long(
    env: &mut JNIEnv<'_>,
    map: &JObject<'_>,
    key: &str,
    default: i64,
) -> Result<i64, String> {
    let key = env.new_string(key).map_err(jni_error)?;
    env.call_method(
        map,
        "getLong",
        "(Ljava/lang/String;J)J",
        &[JValue::Object(&key), JValue::Long(default)],
    )
    .and_then(|value| value.j())
    .map_err(jni_error)
}

fn map_float(
    env: &mut JNIEnv<'_>,
    map: &JObject<'_>,
    key: &str,
    default: f32,
) -> Result<f32, String> {
    let key = env.new_string(key).map_err(jni_error)?;
    env.call_method(
        map,
        "getFloat",
        "(Ljava/lang/String;F)F",
        &[JValue::Object(&key), JValue::Float(default)],
    )
    .and_then(|value| value.f())
    .map_err(jni_error)
}

fn jni_error(error: jni::errors::Error) -> String {
    format!("Wear Data Layer JNI error: {error}")
}
