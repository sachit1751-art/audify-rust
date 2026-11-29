package com.music.audify.platform;

import android.app.NativeActivity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;

/**
 * Android foreground-service lifecycle and notification adapter only.
 * Queue state, HTTP transfers, persistence, retry and cancellation live in Rust.
 */
public final class RustDownloadService extends Service {
    private static final String CHANNEL_ID = "audify_rust_downloads";
    private static final int NOTIFICATION_ID = 4110;
    private static final String ACTION_START = "com.music.audify.rust.DOWNLOAD_START";
    private static final String ACTION_UPDATE = "com.music.audify.rust.DOWNLOAD_UPDATE";
    private static final String ACTION_CANCEL = "com.music.audify.rust.DOWNLOAD_CANCEL";
    private static volatile boolean serviceStarted;

    static { System.loadLibrary("audify_app"); }

    private static native void onNativeDownloadCancel();

    private String title = "Preparing download";
    private long downloaded;
    private long total = -1;

    public static void start(Context context, String title) {
        Intent intent = new Intent(context, RustDownloadService.class)
                .setAction(ACTION_START)
                .putExtra("title", title);
        start(context, intent);
    }

    public static void update(Context context, String title, long downloaded, long total) {
        Intent intent = new Intent(context, RustDownloadService.class)
                .setAction(ACTION_UPDATE)
                .putExtra("title", title)
                .putExtra("downloaded", downloaded)
                .putExtra("total", total);
        start(context, intent);
    }

    private static void start(Context context, Intent intent) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !serviceStarted) {
            context.startForegroundService(intent);
        } else {
            context.startService(intent);
        }
    }

    public static void stop(Context context) {
        context.stopService(new Intent(context, RustDownloadService.class));
    }

    @Override
    public void onCreate() {
        super.onCreate();
        serviceStarted = true;
        createChannel();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        // Promote before doing any other work. Android terminates a service that
        // was started as foreground but misses the promotion deadline.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(NOTIFICATION_ID, buildNotification(), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC);
        } else {
            startForeground(NOTIFICATION_ID, buildNotification());
        }
        if (intent != null) {
            String action = intent.getAction();
            if (ACTION_CANCEL.equals(action)) {
                try { onNativeDownloadCancel(); }
                catch (UnsatisfiedLinkError ignored) { /* Rust runtime is not loaded yet. */ }
                title = "Cancelling download…";
            } else if (ACTION_START.equals(action) || ACTION_UPDATE.equals(action)) {
                title = intent.getStringExtra("title");
                if (title == null || title.isEmpty()) title = "Downloading";
                downloaded = Math.max(0, intent.getLongExtra("downloaded", 0));
                total = intent.getLongExtra("total", -1);
            }
        }
        updateNotification();
        return START_NOT_STICKY;
    }

    private void createChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            NotificationChannel channel = new NotificationChannel(
                    CHANNEL_ID, "Downloads", NotificationManager.IMPORTANCE_LOW);
            channel.setDescription("Downloads continuing in the background");
            channel.setShowBadge(false);
            getSystemService(NotificationManager.class).createNotificationChannel(channel);
        }
    }

    private PendingIntent cancelIntent() {
        Intent intent = new Intent(this, RustDownloadService.class).setAction(ACTION_CANCEL);
        return PendingIntent.getService(this, 0, intent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    private Notification buildNotification() {
        Notification.Builder builder = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O
                ? new Notification.Builder(this, CHANNEL_ID) : new Notification.Builder(this);
        Intent launch = new Intent(this, NativeActivity.class)
                .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent content = PendingIntent.getActivity(this, 1, launch,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        boolean known = total > 0;
        int percent = known ? (int) Math.min(100, downloaded * 100.0 / total) : 0;
        return builder
                .setSmallIcon(android.R.drawable.stat_sys_download)
                .setContentTitle(title)
                .setContentText(known ? formatBytes(downloaded) + " of " + formatBytes(total) : formatBytes(downloaded))
                .setContentIntent(content)
                .setProgress(100, percent, !known)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setCategory(Notification.CATEGORY_PROGRESS)
                .addAction(new Notification.Action.Builder(
                        android.R.drawable.ic_menu_close_clear_cancel, "Cancel", cancelIntent()).build())
                .build();
    }

    private static String formatBytes(long bytes) {
        if (bytes < 1024) return bytes + " B";
        if (bytes < 1024L * 1024) return String.format(java.util.Locale.ROOT, "%.1f KB", bytes / 1024.0);
        if (bytes < 1024L * 1024 * 1024) return String.format(java.util.Locale.ROOT, "%.1f MB", bytes / (1024.0 * 1024));
        return String.format(java.util.Locale.ROOT, "%.2f GB", bytes / (1024.0 * 1024 * 1024));
    }

    private void updateNotification() {
        NotificationManager manager = getSystemService(NotificationManager.class);
        if (manager != null) manager.notify(NOTIFICATION_ID, buildNotification());
    }

    @Override public IBinder onBind(Intent intent) { return null; }

    @Override
    public void onDestroy() {
        serviceStarted = false;
        super.onDestroy();
    }
}
