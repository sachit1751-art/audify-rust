package com.music.audify.platform;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.media.MediaMetadata;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.os.Build;
import android.os.IBinder;
import android.app.NativeActivity;

/**
 * Android platform adapter only. Playback state, queue, audio decoding and
 * command policy live in Rust; this service owns framework lifecycle objects
 * and forwards external controls into the Rust runtime.
 */
public final class RustPlaybackService extends Service {
    private static final String CHANNEL_ID = "audify_rust_playback";
    private static final int NOTIFICATION_ID = 4107;
    private static final String ACTION_UPDATE = "com.music.audify.rust.UPDATE";
    private static final String ACTION_PLAY = "com.music.audify.rust.PLAY";
    private static final String ACTION_PAUSE = "com.music.audify.rust.PAUSE";
    private static final String ACTION_NEXT = "com.music.audify.rust.NEXT";
    private static final String ACTION_PREVIOUS = "com.music.audify.rust.PREVIOUS";
    private static volatile boolean serviceStarted;

    static {
        System.loadLibrary("audify_app");
    }

    private MediaSession mediaSession;
    private AudioManager audioManager;
    private AudioFocusRequest audioFocusRequest;
    private boolean audioFocusRequested;
    private boolean transientFocusLoss;
    private BroadcastReceiver noisyReceiver;
    private String title = "Audify";
    private String artist = "Ready to play";
    private String album = "";
    private long durationMs;
    private long positionMs;
    private boolean playing;
    private boolean receiverRegistered;

    private static native void onNativeMediaCommand(String command, long argument);

    public static void update(Context context, String title, String artist, String album,
                              long durationMs, long positionMs, boolean playing) {
        Intent intent = new Intent(context, RustPlaybackService.class)
                .setAction(ACTION_UPDATE)
                .putExtra("title", title)
                .putExtra("artist", artist)
                .putExtra("album", album)
                .putExtra("duration", durationMs)
                .putExtra("position", positionMs)
                .putExtra("playing", playing);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !serviceStarted) {
            context.startForegroundService(intent);
        } else {
            context.startService(intent);
        }
    }

    public static void stop(Context context) {
        context.stopService(new Intent(context, RustPlaybackService.class));
    }

    @Override
    public void onCreate() {
        super.onCreate();
        serviceStarted = true;
        createNotificationChannel();
        audioManager = (AudioManager) getSystemService(AUDIO_SERVICE);
        createMediaSession();
        registerNoisyReceiver();
        startForeground(NOTIFICATION_ID, buildNotification());
    }

    private void createMediaSession() {
        mediaSession = new MediaSession(this, "Audify Rust Playback");
        mediaSession.setFlags(MediaSession.FLAG_HANDLES_MEDIA_BUTTONS
                | MediaSession.FLAG_HANDLES_TRANSPORT_CONTROLS);
        Intent launch = new Intent(this, NativeActivity.class)
                .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent sessionActivity = PendingIntent.getActivity(this, 0, launch,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        mediaSession.setSessionActivity(sessionActivity);
        mediaSession.setCallback(new MediaSession.Callback() {
            @Override public void onPlay() { requestAudioFocus(); dispatch("play", 0); }
            @Override public void onPause() { transientFocusLoss = false; dispatch("pause", 0); abandonAudioFocus(); }
            @Override public void onSkipToNext() { dispatch("next", 0); }
            @Override public void onSkipToPrevious() { dispatch("previous", 0); }
            @Override public void onSeekTo(long positionMs) { dispatch("seek", positionMs); }
            @Override public void onStop() { transientFocusLoss = false; dispatch("pause", 0); abandonAudioFocus(); }
        });
        mediaSession.setActive(true);
        publishSessionState();
    }

    private void requestAudioFocus() {
        if (audioManager == null) return;
        if (audioFocusRequested) return;
        AudioManager.OnAudioFocusChangeListener listener = change -> {
            if (change == AudioManager.AUDIOFOCUS_GAIN) {
                audioFocusRequested = true;
                transientFocusLoss = false;
                dispatch("focus_gain", 0);
            }
            else if (change == AudioManager.AUDIOFOCUS_LOSS) {
                audioFocusRequested = false;
                transientFocusLoss = false;
                audioFocusRequest = null;
                dispatch("focus_loss", 0);
            }
            else if (change == AudioManager.AUDIOFOCUS_LOSS_TRANSIENT) {
                transientFocusLoss = true;
                dispatch("focus_loss_transient", 0);
            }
            else if (change == AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK) {
                transientFocusLoss = true;
                dispatch("focus_duck", 0);
            }
        };
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            AudioAttributes attributes = new AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_MEDIA)
                    .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                    .build();
            audioFocusRequest = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                    .setAudioAttributes(attributes)
                    .setOnAudioFocusChangeListener(listener)
                    .setWillPauseWhenDucked(true)
                    .build();
            audioFocusRequested = audioManager.requestAudioFocus(audioFocusRequest)
                    == AudioManager.AUDIOFOCUS_REQUEST_GRANTED;
        } else {
            audioFocusRequested = audioManager.requestAudioFocus(listener, AudioManager.STREAM_MUSIC,
                    AudioManager.AUDIOFOCUS_GAIN) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED;
        }
    }

    private void abandonAudioFocus() {
        if (audioManager == null) return;
        if (transientFocusLoss) return;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && audioFocusRequest != null) {
            audioManager.abandonAudioFocusRequest(audioFocusRequest);
            audioFocusRequest = null;
        }
        audioFocusRequested = false;
    }

    private void registerNoisyReceiver() {
        noisyReceiver = new BroadcastReceiver() {
            @Override public void onReceive(Context context, Intent intent) {
                if (AudioManager.ACTION_AUDIO_BECOMING_NOISY.equals(intent.getAction())) {
                    transientFocusLoss = false;
                    dispatch("noisy", 0);
                }
            }
        };
        IntentFilter filter = new IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY);
        if (Build.VERSION.SDK_INT >= 33) registerReceiver(noisyReceiver, filter, Context.RECEIVER_NOT_EXPORTED);
        else registerReceiver(noisyReceiver, filter);
        receiverRegistered = true;
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null) {
            String action = intent.getAction();
            if (ACTION_PLAY.equals(action)) { requestAudioFocus(); dispatch("play", 0); }
            else if (ACTION_PAUSE.equals(action)) { transientFocusLoss = false; dispatch("pause", 0); abandonAudioFocus(); }
            else if (ACTION_NEXT.equals(action)) dispatch("next", 0);
            else if (ACTION_PREVIOUS.equals(action)) dispatch("previous", 0);
            else if (ACTION_UPDATE.equals(action) && intent.hasExtra("title")) {
                title = intent.getStringExtra("title");
                artist = intent.getStringExtra("artist");
                album = intent.getStringExtra("album");
                durationMs = Math.max(0, intent.getLongExtra("duration", 0));
                positionMs = Math.max(0, intent.getLongExtra("position", 0));
                playing = intent.getBooleanExtra("playing", false);
                if (playing) requestAudioFocus();
                else abandonAudioFocus();
                publishSessionState();
                updateNotification();
            }
        }
        return START_STICKY;
    }

    private void publishSessionState() {
        if (mediaSession == null) return;
        MediaMetadata metadata = new MediaMetadata.Builder()
                .putString(MediaMetadata.METADATA_KEY_TITLE, title)
                .putString(MediaMetadata.METADATA_KEY_ARTIST, artist)
                .putString(MediaMetadata.METADATA_KEY_ALBUM, album)
                .putLong(MediaMetadata.METADATA_KEY_DURATION, durationMs)
                .build();
        mediaSession.setMetadata(metadata);
        long actions = PlaybackState.ACTION_PLAY | PlaybackState.ACTION_PAUSE
                | PlaybackState.ACTION_PLAY_PAUSE | PlaybackState.ACTION_SKIP_TO_NEXT
                | PlaybackState.ACTION_SKIP_TO_PREVIOUS | PlaybackState.ACTION_SEEK_TO
                | PlaybackState.ACTION_STOP;
        PlaybackState state = new PlaybackState.Builder()
                .setActions(actions)
                .setState(playing ? PlaybackState.STATE_PLAYING : PlaybackState.STATE_PAUSED,
                        positionMs, playing ? 1.0f : 0.0f)
                .build();
        mediaSession.setPlaybackState(state);
    }

    private void createNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            NotificationChannel channel = new NotificationChannel(CHANNEL_ID,
                    "Audify playback", NotificationManager.IMPORTANCE_LOW);
            channel.setDescription("Playback controls and current music");
            channel.setShowBadge(false);
            ((NotificationManager) getSystemService(NOTIFICATION_SERVICE)).createNotificationChannel(channel);
        }
    }

    private PendingIntent actionIntent(String action, int requestCode) {
        Intent intent = new Intent(this, RustPlaybackService.class).setAction(action);
        return PendingIntent.getService(this, requestCode, intent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    private Notification buildNotification() {
        Notification.Builder builder = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O
                ? new Notification.Builder(this, CHANNEL_ID) : new Notification.Builder(this);
        Intent launch = new Intent(this, NativeActivity.class)
                .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent content = PendingIntent.getActivity(this, 0, launch,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        builder.setSmallIcon(android.R.drawable.ic_media_play)
                .setContentTitle(title)
                .setContentText(artist)
                .setContentIntent(content)
                .setVisibility(Notification.VISIBILITY_PUBLIC)
                .setCategory(Notification.CATEGORY_TRANSPORT)
                .setOnlyAlertOnce(true)
                .setOngoing(playing)
                .addAction(new Notification.Action.Builder(android.R.drawable.ic_media_previous,
                        "Previous", actionIntent(ACTION_PREVIOUS, 1)).build())
                .addAction(new Notification.Action.Builder(
                        playing ? android.R.drawable.ic_media_pause : android.R.drawable.ic_media_play,
                        playing ? "Pause" : "Play",
                        actionIntent(playing ? ACTION_PAUSE : ACTION_PLAY, 2)).build())
                .addAction(new Notification.Action.Builder(android.R.drawable.ic_media_next,
                        "Next", actionIntent(ACTION_NEXT, 3)).build());
        if (mediaSession != null && Build.VERSION.SDK_INT >= 24) {
            builder.setStyle(new Notification.MediaStyle().setMediaSession(mediaSession.getSessionToken())
                    .setShowActionsInCompactView(0, 1, 2));
        }
        return builder.build();
    }

    private void updateNotification() {
        ((NotificationManager) getSystemService(NOTIFICATION_SERVICE))
                .notify(NOTIFICATION_ID, buildNotification());
    }

    private static void dispatch(String command, long argument) {
        try { onNativeMediaCommand(command, argument); }
        catch (UnsatisfiedLinkError ignored) { /* Native runtime is not initialized yet. */ }
    }

    @Override public IBinder onBind(Intent intent) { return null; }

    @Override
    public void onDestroy() {
        if (receiverRegistered && noisyReceiver != null) unregisterReceiver(noisyReceiver);
        abandonAudioFocus();
        if (mediaSession != null) {
            mediaSession.setActive(false);
            mediaSession.release();
            mediaSession = null;
        }
        stopForeground(true);
        serviceStarted = false;
        super.onDestroy();
    }
}
