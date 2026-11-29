use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

#[cfg(all(not(target_os = "android"), feature = "cpal-output"))]
use cpal::{
    FromSample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use rtrb::{Consumer, RingBuffer};
#[cfg(target_os = "android")]
use std::ffi::c_void;
use symphonia::core::{
    audio::SampleBuffer,
    codecs::{Decoder, DecoderOptions},
    errors::Error as DecodeError,
    formats::{FormatOptions, FormatReader},
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
    probe::Hint,
};

mod http_range;

const RING_CAPACITY: usize = 48_000 * 2;

#[derive(Debug)]
pub enum AudioError {
    Io(std::io::Error),
    NoOutputDevice,
    OutputConfig(String),
    OutputStream(String),
    UnsupportedOutputFormat(String),
    UnsupportedInput(String),
    Decode(String),
}

impl std::fmt::Display for AudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "audio file error: {error}"),
            Self::NoOutputDevice => write!(f, "no default audio output device is available"),
            Self::OutputConfig(error) => write!(f, "could not read output configuration: {error}"),
            Self::OutputStream(error) => write!(f, "could not open audio output: {error}"),
            Self::UnsupportedOutputFormat(format) => {
                write!(f, "unsupported output sample format: {format}")
            }
            Self::UnsupportedInput(error) => write!(f, "unsupported audio input: {error}"),
            Self::Decode(error) => write!(f, "audio decode error: {error}"),
        }
    }
}

impl std::error::Error for AudioError {}

fn normalize_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        1.0
    }
}

impl From<std::io::Error> for AudioError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineState {
    Playing,
    Paused,
    Stopped,
    Ended,
}

/// Local-file audio playback using Symphonia decoding and native device output.
/// Android lifecycle, focus, and MediaSession ownership are intentionally separate adapters.
pub struct AudioEngine {
    path: PathBuf,
    _stream: OutputStream,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
    played_samples: Arc<AtomicU64>,
    drained: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    sample_rate: u32,
    channels: u16,
}

/// Decoder/container preparation completed off the UI thread. The native
/// output stream is created only when this value is installed on the owner
/// thread, keeping Android AAudio handles on their creation thread.
pub struct PreparedAudio {
    path: PathBuf,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    input_rate: u32,
    input_channels: usize,
}

impl AudioEngine {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, AudioError> {
        let path = path.as_ref().to_path_buf();
        let file = File::open(&path)?;
        Self::open_file(file, &path)
    }

    /// Opens an already-authorized file descriptor, such as one detached from Android's
    /// `ContentResolver`. `source_hint` is used only for decoder format hints.
    pub fn open_file(file: File, source_hint: impl AsRef<Path>) -> Result<Self, AudioError> {
        Self::start_prepared(Self::prepare_file(file, source_hint)?)
    }

    pub fn prepare_file(
        file: File,
        source_hint: impl AsRef<Path>,
    ) -> Result<PreparedAudio, AudioError> {
        let path = source_hint.as_ref().to_path_buf();
        Self::prepare_source(Box::new(file), &path)
    }

    /// Opens a remote HTTPS audio resource through a seekable HTTP Range source.
    /// The signed URL is held only by this live playback session and is never persisted.
    pub fn open_url(url: &str, source_hint: impl AsRef<Path>) -> Result<Self, AudioError> {
        Self::start_prepared(Self::prepare_url(url, source_hint)?)
    }

    pub fn prepare_url(
        url: &str,
        source_hint: impl AsRef<Path>,
    ) -> Result<PreparedAudio, AudioError> {
        let parsed = url
            .parse::<hyper::Uri>()
            .map_err(|error| AudioError::UnsupportedInput(error.to_string()))?;
        if parsed.scheme_str() != Some("https") || parsed.authority().is_none() {
            return Err(AudioError::UnsupportedInput(
                "remote playback requires an HTTPS stream URL".into(),
            ));
        }
        let source = http_range::HttpRangeSource::open(url)
            .map_err(|error| AudioError::UnsupportedInput(error.to_string()))?;
        Self::prepare_source(Box::new(source), source_hint.as_ref())
    }

    fn prepare_source(
        source: Box<dyn MediaSource>,
        path: &Path,
    ) -> Result<PreparedAudio, AudioError> {
        let (format, decoder, track_id, input_rate, input_channels) = open_decoder(source, path)?;
        Ok(PreparedAudio {
            path: path.to_path_buf(),
            format,
            decoder,
            track_id,
            input_rate,
            input_channels,
        })
    }

    pub fn start_prepared(prepared: PreparedAudio) -> Result<Self, AudioError> {
        let PreparedAudio {
            path,
            mut format,
            mut decoder,
            track_id,
            input_rate,
            input_channels,
        } = prepared;
        let (mut producer, consumer) = RingBuffer::new(RING_CAPACITY);
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let volume = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
        let decoded_frames = Arc::new(AtomicU64::new(0));
        let played_samples = Arc::new(AtomicU64::new(0));

        let worker_finished = Arc::new(AtomicBool::new(false));
        let drained = Arc::new(AtomicBool::new(false));
        let (stream, output_rate, output_channels) = create_output(
            consumer,
            Arc::clone(&paused),
            Arc::clone(&worker_finished),
            Arc::clone(&drained),
            Arc::clone(&played_samples),
            Arc::clone(&volume),
        )?;

        stream.start()?;

        let worker_stop = Arc::clone(&stop);
        let worker_paused = Arc::clone(&paused);
        let worker_frames = Arc::clone(&decoded_frames);
        let worker_finished_flag = Arc::clone(&worker_finished);
        let worker = thread::Builder::new()
            .name("audify-audio-decode".into())
            .spawn(move || {
                decode_to_output(
                    &mut format,
                    decoder.as_mut(),
                    track_id,
                    input_rate,
                    input_channels,
                    output_rate,
                    output_channels,
                    &mut producer,
                    &worker_stop,
                    &worker_paused,
                    &worker_frames,
                );
                worker_finished_flag.store(true, Ordering::Release);
            })
            .map_err(AudioError::Io)?;

        Ok(Self {
            path,
            _stream: stream,
            stop,
            paused,
            volume,
            played_samples,
            drained,
            worker: Some(worker),
            sample_rate: output_rate,
            channels: output_channels,
        })
    }

    pub fn pause(&self) {
        self.paused.store(true, Ordering::Release);
    }
    pub fn resume(&self) {
        self.paused.store(false, Ordering::Release);
    }

    pub fn set_volume(&self, volume: f32) {
        self.volume
            .store(normalize_volume(volume).to_bits(), Ordering::Release);
    }

    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume.load(Ordering::Acquire))
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.paused.store(false, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
    pub fn state(&self) -> EngineState {
        if self.stop.load(Ordering::Acquire) {
            EngineState::Stopped
        } else if self.paused.load(Ordering::Acquire) {
            EngineState::Paused
        } else if self.drained.load(Ordering::Acquire) {
            EngineState::Ended
        } else {
            EngineState::Playing
        }
    }
    pub fn elapsed(&self) -> Duration {
        let samples = self.played_samples.load(Ordering::Relaxed);
        let frames = samples / self.channels.max(1) as u64;
        Duration::from_secs_f64(frames as f64 / self.sample_rate.max(1) as f64)
    }
    pub fn output_format(&self) -> (u32, u16) {
        (self.sample_rate, self.channels)
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

type DecoderBundle = (Box<dyn FormatReader>, Box<dyn Decoder>, u32, u32, usize);

fn open_decoder(source: Box<dyn MediaSource>, path: &Path) -> Result<DecoderBundle, AudioError> {
    let source = MediaSourceStream::new(source, Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|value| value.to_str()) {
        hint.with_extension(extension);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            source,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|error| AudioError::Decode(error.to_string()))?;
    let format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| AudioError::UnsupportedInput("file contains no audio track".into()))?;
    let track_id = track.id;
    let sample_rate = track
        .codec_params
        .sample_rate
        .ok_or_else(|| AudioError::UnsupportedInput("audio track has no sample rate".into()))?;
    let channels = track
        .codec_params
        .channels
        .ok_or_else(|| AudioError::UnsupportedInput("audio track has no channel layout".into()))?
        .count();
    let decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|error| AudioError::Decode(error.to_string()))?;
    Ok((format, decoder, track_id, sample_rate, channels))
}

#[cfg(all(not(target_os = "android"), feature = "cpal-output"))]
struct OutputStream(cpal::Stream);

#[cfg(all(not(target_os = "android"), feature = "cpal-output"))]
impl OutputStream {
    fn start(&self) -> Result<(), AudioError> {
        self.0
            .play()
            .map_err(|error| AudioError::OutputStream(error.to_string()))
    }
}

#[cfg(all(not(target_os = "android"), feature = "cpal-output"))]
fn create_output(
    consumer: Consumer<f32>,
    paused: Arc<AtomicBool>,
    worker_finished: Arc<AtomicBool>,
    drained: Arc<AtomicBool>,
    played_samples: Arc<AtomicU64>,
    volume: Arc<AtomicU32>,
) -> Result<(OutputStream, u32, u16), AudioError> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or(AudioError::NoOutputDevice)?;
    let supported = device
        .default_output_config()
        .map_err(|error| AudioError::OutputConfig(error.to_string()))?;
    let sample_rate = supported.sample_rate();
    let channels = supported.channels();
    let config: cpal::StreamConfig = supported.clone().into();
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build_cpal_output::<f32>(
            &device,
            config,
            consumer,
            paused,
            worker_finished,
            drained,
            played_samples,
            Arc::clone(&volume),
        )?,
        SampleFormat::I16 => build_cpal_output::<i16>(
            &device,
            config,
            consumer,
            paused,
            worker_finished,
            drained,
            played_samples,
            Arc::clone(&volume),
        )?,
        SampleFormat::U16 => build_cpal_output::<u16>(
            &device,
            config,
            consumer,
            paused,
            worker_finished,
            drained,
            played_samples,
            volume,
        )?,
        format => return Err(AudioError::UnsupportedOutputFormat(format.to_string())),
    };
    Ok((OutputStream(stream), sample_rate, channels))
}

#[cfg(all(not(target_os = "android"), feature = "cpal-output"))]
fn build_cpal_output<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut consumer: Consumer<f32>,
    paused: Arc<AtomicBool>,
    worker_finished: Arc<AtomicBool>,
    drained: Arc<AtomicBool>,
    played_samples: Arc<AtomicU64>,
    volume: Arc<AtomicU32>,
) -> Result<cpal::Stream, AudioError>
where
    T: SizedSample + FromSample<f32>,
{
    device
        .build_output_stream(
            config,
            move |output: &mut [T], _| {
                let volume = f32::from_bits(volume.load(Ordering::Relaxed));
                if paused.load(Ordering::Relaxed) {
                    for sample in output {
                        *sample = T::from_sample(0.0);
                    }
                } else {
                    for sample in output {
                        match consumer.pop() {
                            Ok(value) => {
                                *sample = T::from_sample(value * volume);
                                played_samples.fetch_add(1, Ordering::Relaxed);
                            }
                            Err(_) => {
                                *sample = T::from_sample(0.0);
                                if worker_finished.load(Ordering::Acquire) {
                                    drained.store(true, Ordering::Release);
                                }
                            }
                        }
                    }
                }
            },
            |error| eprintln!("Audify audio output error: {error}"),
            None,
        )
        .map_err(|error| AudioError::OutputStream(error.to_string()))
}

#[cfg(all(not(target_os = "android"), not(feature = "cpal-output")))]
struct OutputStream;

#[cfg(all(not(target_os = "android"), not(feature = "cpal-output")))]
impl OutputStream {
    fn start(&self) -> Result<(), AudioError> {
        Ok(())
    }
}

#[cfg(all(not(target_os = "android"), not(feature = "cpal-output")))]
fn create_output(
    _consumer: Consumer<f32>,
    _paused: Arc<AtomicBool>,
    _worker_finished: Arc<AtomicBool>,
    _drained: Arc<AtomicBool>,
    _played_samples: Arc<AtomicU64>,
    _volume: Arc<AtomicU32>,
) -> Result<(OutputStream, u32, u16), AudioError> {
    Err(AudioError::NoOutputDevice)
}

#[cfg(target_os = "android")]
type AAudioStream = c_void;
#[cfg(target_os = "android")]
type AAudioStreamBuilder = c_void;
#[cfg(target_os = "android")]
type AAudioDataCallback =
    unsafe extern "C" fn(*mut AAudioStream, *mut c_void, *mut c_void, i32) -> i32;

#[cfg(target_os = "android")]
struct AndroidCallbackState {
    consumer: Consumer<f32>,
    paused: Arc<AtomicBool>,
    worker_finished: Arc<AtomicBool>,
    drained: Arc<AtomicBool>,
    played_samples: Arc<AtomicU64>,
    volume: Arc<AtomicU32>,
    channels: usize,
}

#[cfg(target_os = "android")]
struct OutputStream {
    stream: *mut AAudioStream,
    _callback_state: *mut AndroidCallbackState,
}

#[cfg(target_os = "android")]
impl OutputStream {
    fn start(&self) -> Result<(), AudioError> {
        let result = unsafe { AAudioStream_requestStart(self.stream) };
        if result == 0 {
            Ok(())
        } else {
            Err(AudioError::OutputStream(format!(
                "AAudio start failed ({result})"
            )))
        }
    }
}

#[cfg(target_os = "android")]
impl Drop for OutputStream {
    fn drop(&mut self) {
        unsafe {
            if !self.stream.is_null() {
                let _ = AAudioStream_requestStop(self.stream);
                let _ = AAudioStream_close(self.stream);
            }
            if !self._callback_state.is_null() {
                drop(Box::from_raw(self._callback_state));
            }
        }
    }
}

#[cfg(target_os = "android")]
#[link(name = "aaudio")]
unsafe extern "C" {
    fn AAudio_createStreamBuilder(builder: *mut *mut AAudioStreamBuilder) -> i32;
    fn AAudioStreamBuilder_delete(builder: *mut AAudioStreamBuilder);
    fn AAudioStreamBuilder_setDirection(builder: *mut AAudioStreamBuilder, direction: i32);
    fn AAudioStreamBuilder_setFormat(builder: *mut AAudioStreamBuilder, format: i32);
    fn AAudioStreamBuilder_setChannelCount(builder: *mut AAudioStreamBuilder, channels: i32);
    fn AAudioStreamBuilder_setSampleRate(builder: *mut AAudioStreamBuilder, sample_rate: i32);
    fn AAudioStreamBuilder_setPerformanceMode(builder: *mut AAudioStreamBuilder, mode: i32);
    fn AAudioStreamBuilder_setSharingMode(builder: *mut AAudioStreamBuilder, mode: i32);
    fn AAudioStreamBuilder_setDataCallback(
        builder: *mut AAudioStreamBuilder,
        callback: Option<AAudioDataCallback>,
        user_data: *mut c_void,
    );
    fn AAudioStreamBuilder_openStream(
        builder: *mut AAudioStreamBuilder,
        stream: *mut *mut AAudioStream,
    ) -> i32;
    fn AAudioStream_requestStart(stream: *mut AAudioStream) -> i32;
    fn AAudioStream_requestStop(stream: *mut AAudioStream) -> i32;
    fn AAudioStream_close(stream: *mut AAudioStream) -> i32;
    fn AAudioStream_getSampleRate(stream: *mut AAudioStream) -> i32;
    fn AAudioStream_getChannelCount(stream: *mut AAudioStream) -> i32;
}

#[cfg(target_os = "android")]
unsafe extern "C" fn android_audio_callback(
    _stream: *mut AAudioStream,
    user_data: *mut c_void,
    audio_data: *mut c_void,
    num_frames: i32,
) -> i32 {
    if user_data.is_null() || audio_data.is_null() || num_frames <= 0 {
        return 0;
    }
    let state = unsafe { &mut *(user_data.cast::<AndroidCallbackState>()) };
    let sample_count = num_frames as usize * state.channels;
    let output = unsafe { std::slice::from_raw_parts_mut(audio_data.cast::<f32>(), sample_count) };
    if state.paused.load(Ordering::Relaxed) {
        output.fill(0.0);
    } else {
        let volume = f32::from_bits(state.volume.load(Ordering::Relaxed));
        for sample in output {
            match state.consumer.pop() {
                Ok(value) => {
                    *sample = value * volume;
                    state.played_samples.fetch_add(1, Ordering::Relaxed);
                }
                Err(_) => {
                    *sample = 0.0;
                    if state.worker_finished.load(Ordering::Acquire) {
                        state.drained.store(true, Ordering::Release);
                    }
                }
            }
        }
    }
    0
}

#[cfg(target_os = "android")]
fn create_output(
    consumer: Consumer<f32>,
    paused: Arc<AtomicBool>,
    worker_finished: Arc<AtomicBool>,
    drained: Arc<AtomicBool>,
    played_samples: Arc<AtomicU64>,
    volume: Arc<AtomicU32>,
) -> Result<(OutputStream, u32, u16), AudioError> {
    const AAUDIO_OK: i32 = 0;
    let mut builder = std::ptr::null_mut();
    let create_result = unsafe { AAudio_createStreamBuilder(&mut builder) };
    if create_result != AAUDIO_OK || builder.is_null() {
        return Err(AudioError::OutputStream(format!(
            "AAudio builder creation failed ({create_result})"
        )));
    }
    let callback_state = Box::new(AndroidCallbackState {
        consumer,
        paused,
        worker_finished,
        drained,
        played_samples,
        volume,
        channels: 2,
    });
    let callback_ptr = Box::into_raw(callback_state);
    unsafe {
        AAudioStreamBuilder_setDirection(builder, 0);
        AAudioStreamBuilder_setFormat(builder, 2);
        AAudioStreamBuilder_setChannelCount(builder, 2);
        AAudioStreamBuilder_setSampleRate(builder, 48_000);
        AAudioStreamBuilder_setPerformanceMode(builder, 12);
        AAudioStreamBuilder_setSharingMode(builder, 1);
        AAudioStreamBuilder_setDataCallback(
            builder,
            Some(android_audio_callback),
            callback_ptr.cast(),
        );
    }
    let mut stream = std::ptr::null_mut();
    let open_result = unsafe { AAudioStreamBuilder_openStream(builder, &mut stream) };
    unsafe {
        AAudioStreamBuilder_delete(builder);
    }
    if open_result != AAUDIO_OK || stream.is_null() {
        unsafe {
            drop(Box::from_raw(callback_ptr));
        }
        return Err(AudioError::OutputStream(format!(
            "AAudio stream open failed ({open_result})"
        )));
    }
    let sample_rate = unsafe { AAudioStream_getSampleRate(stream) };
    let channels = unsafe { AAudioStream_getChannelCount(stream) };
    if sample_rate <= 0 || channels <= 0 {
        unsafe {
            let _ = AAudioStream_close(stream);
            drop(Box::from_raw(callback_ptr));
        }
        return Err(AudioError::OutputStream(
            "AAudio returned an invalid output format".into(),
        ));
    }
    unsafe {
        (*callback_ptr).channels = channels as usize;
    }
    Ok((
        OutputStream {
            stream,
            _callback_state: callback_ptr,
        },
        sample_rate as u32,
        channels as u16,
    ))
}
#[allow(clippy::too_many_arguments)]
fn decode_to_output(
    format: &mut Box<dyn FormatReader>,
    decoder: &mut dyn Decoder,
    track_id: u32,
    input_rate: u32,
    input_channels: usize,
    output_rate: u32,
    output_channels: u16,
    producer: &mut rtrb::Producer<f32>,
    stop: &AtomicBool,
    paused: &AtomicBool,
    decoded_frames: &AtomicU64,
) {
    let mut sample_buffer: Option<SampleBuffer<f32>> = None;
    let mut resample_phase = 0_u64;
    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        while paused.load(Ordering::Acquire) && !stop.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(10));
        }
        if stop.load(Ordering::Acquire) {
            break;
        }
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(DecodeError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(DecodeError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(_) => break,
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(DecodeError::DecodeError(_)) => continue,
            Err(DecodeError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(_) => break,
        };
        if sample_buffer
            .as_ref()
            .is_none_or(|buffer| buffer.capacity() < decoded.capacity())
        {
            sample_buffer = Some(SampleBuffer::<f32>::new(
                decoded.capacity() as u64,
                *decoded.spec(),
            ));
        }
        let Some(buffer) = sample_buffer.as_mut() else {
            continue;
        };
        buffer.copy_interleaved_ref(decoded);
        let samples = buffer.samples();
        for frame in samples.chunks(input_channels.max(1)) {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            while paused.load(Ordering::Acquire) && !stop.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(10));
            }
            if stop.load(Ordering::Acquire) {
                return;
            }
            let mono = frame.iter().copied().sum::<f32>() / frame.len().max(1) as f32;
            let (left, right) = if frame.len() == 1 {
                (mono, mono)
            } else {
                (frame[0], frame[1])
            };
            resample_phase += output_rate as u64;
            while resample_phase >= input_rate as u64 {
                resample_phase -= input_rate as u64;
                for channel in 0..output_channels as usize {
                    let sample = match channel {
                        0 if output_channels > 1 => left,
                        1 if output_channels > 1 => right,
                        0 => mono,
                        _ => 0.0,
                    };
                    let mut pending = sample;
                    loop {
                        match producer.push(pending) {
                            Ok(()) => break,
                            Err(rtrb::PushError::Full(value)) => {
                                pending = value;
                                if stop.load(Ordering::Relaxed) {
                                    return;
                                }
                                if paused.load(Ordering::Relaxed) {
                                    thread::sleep(Duration::from_millis(10));
                                } else {
                                    thread::yield_now();
                                }
                            }
                        }
                    }
                }
                decoded_frames.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_state_type_has_expected_states() {
        assert_eq!(EngineState::Playing, EngineState::Playing);
        assert_ne!(EngineState::Playing, EngineState::Paused);
        assert_ne!(EngineState::Stopped, EngineState::Ended);
    }

    #[test]
    fn output_volume_is_finite_and_clamped() {
        assert_eq!(normalize_volume(-1.0), 0.0);
        assert_eq!(normalize_volume(0.25), 0.25);
        assert_eq!(normalize_volume(2.0), 1.0);
        assert_eq!(normalize_volume(f32::NAN), 1.0);
        assert_eq!(normalize_volume(f32::INFINITY), 1.0);
    }

    #[test]
    fn prepared_audio_can_be_handed_off_from_a_preparation_worker() {
        fn assert_send<T: Send>() {}
        assert_send::<PreparedAudio>();
    }

    #[test]
    fn remote_engine_rejects_non_https_stream_urls_before_network_access() {
        assert!(AudioEngine::open_url("http://media.example/audio", "stream.mp3").is_err());
        assert!(AudioEngine::open_url("not a URL", "stream.mp3").is_err());
    }

    #[test]
    fn resampling_phase_preserves_duration_for_common_rates() {
        for input_rate in [8_000_u32, 22_050, 44_100, 48_000, 96_000, 192_000] {
            let mut phase = 0_u64;
            let mut output_frames = 0_u64;
            for _ in 0..input_rate {
                phase += 48_000;
                while phase >= input_rate as u64 {
                    phase -= input_rate as u64;
                    output_frames += 1;
                }
            }
            assert_eq!(output_frames, 48_000, "input rate {input_rate}");
        }
    }

    #[test]
    fn symphonia_decodes_a_real_pcm_wave_packet() {
        let path = std::env::temp_dir().join(format!("audify-audio-{}.wav", std::process::id()));
        let pcm = [0x00_u8, 0x00, 0xff, 0x7f, 0x00, 0x80, 0x00, 0x00];
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36_u32 + pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&44_100_u32.to_le_bytes());
        wav.extend_from_slice(&176_400_u32.to_le_bytes());
        wav.extend_from_slice(&4_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(&pcm);
        std::fs::write(&path, wav).unwrap();

        let result = (|| {
            let (mut format, mut decoder, track_id, sample_rate, channels) =
                open_decoder(Box::new(File::open(&path)?), &path)?;
            assert_eq!(sample_rate, 44_100);
            assert_eq!(channels, 2);
            let packet = format
                .next_packet()
                .map_err(|error| AudioError::Decode(error.to_string()))?;
            assert_eq!(packet.track_id(), track_id);
            let decoded = decoder
                .decode(&packet)
                .map_err(|error| AudioError::Decode(error.to_string()))?;
            let mut samples = SampleBuffer::<f32>::new(decoded.capacity() as u64, *decoded.spec());
            samples.copy_interleaved_ref(decoded);
            assert_eq!(samples.samples().len(), 4);
            assert!(samples.samples().iter().all(|sample| sample.is_finite()));
            Ok::<(), AudioError>(())
        })();
        let _ = std::fs::remove_file(path);
        result.unwrap();
    }
}
