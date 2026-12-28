package io.github.super_media_player;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ServiceInfo;
import android.graphics.drawable.Icon;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.media.MediaMetadata;
import android.media.VolumeProvider;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.Bundle;
import android.os.IBinder;
import android.os.PowerManager;
import android.os.SystemClock;
import android.util.Log;
import android.view.KeyEvent;

/**
 * Runs while something is open, so that Android lets the sound go on when the app is not in front.
 * Shows the controls in the notification and on the lock screen, and pauses for calls and other
 * apps. The player itself is in Rust; everything here runs on the main thread.
 */
public class PlaybackService extends Service {
    private static final String TAG = "smp";
    private static final String CHANNEL = "playback";
    private static final int NOTIFICATION = 1;

    // What command() can ask for (src/platform.rs has the same numbers).
    private static final int PLAY = 1;
    private static final int PAUSE = 2;
    private static final int STOP = 3;
    private static final int SEEK_TO = 4;
    private static final int SKIP = 5;
    private static final int NEXT = 6;
    private static final int PREVIOUS = 7;
    private static final int VOLUME = 8;
    private static final long SKIP_MS = 10_000;

    private static final String BACK = "back";
    private static final String FORWARD = "forward";
    private static final String CLOSE = "stop";
    private static final long WAKE_TIMEOUT_MS = 4 * 60 * 60 * 1000L;

    static {
        try {
            System.loadLibrary("super_media_player");
        } catch (Throwable ignored) {
        }
    }

    /** Ask the player for something (src/platform.rs). */
    private static native void command(int what, long ms);

    private static final class State {
        boolean open;
        boolean playing;
        long position;
        /** When it was there. */
        long at;
        long duration;
        String title = "";
        /** Under the title: the station. */
        String from = "";
        boolean online;
        /** A live stream: nowhere to seek to. */
        boolean live;
        boolean next;
        boolean previous;
        float speed;
        /** The TV or speaker it plays on; empty: here. */
        String away = "";
        /** Of the TV, in percent. */
        int volume;

        /** The sound comes out of this phone. */
        boolean heard() {
            return playing && away.isEmpty();
        }
    }

    private static State state = new State();
    private static PlaybackService service;
    private static boolean floating;

    /** The video is in a small window over other apps, or no longer. */
    static void setFloating(boolean now) {
        floating = now;
        if (service != null && state.open) {
            service.tellSession();
        }
    }

    private MediaSession session;
    private AudioManager audio;
    private NotificationManager notifications;
    private AudioFocusRequest focusRequest;
    private boolean hasFocus;
    /** Paused by a call or the like: go on when it is over. */
    private boolean resumeLater;
    private boolean noisyRegistered;
    private boolean foregrounded;
    private boolean stopping;
    private PowerManager.WakeLock wakeLock;
    /** Keeps the Wi-Fi awake with the screen off. */
    private WifiManager.WifiLock wifi;
    private String shown;
    /** What the volume keys change while a TV plays. */
    private VolumeProvider volume;

    /** The player's state changed. */
    static void update(Context context, boolean open, boolean playing, long position,
            long duration, String title, String from, boolean online, boolean live,
            boolean next, boolean previous, float speed, String away, int volume) {
        State s = new State();
        s.open = open;
        s.playing = open && playing;
        s.position = position;
        s.at = SystemClock.elapsedRealtime();
        s.duration = duration;
        s.title = title;
        s.from = from;
        s.online = online;
        s.live = live;
        s.next = next;
        s.previous = previous;
        s.speed = speed;
        s.away = away;
        s.volume = volume;
        state = s;
        if (service != null && !service.stopping) {
            service.apply();
        } else if (open) {
            try {
                context.startForegroundService(new Intent(context, PlaybackService.class));
            } catch (IllegalStateException e) {
                // Not allowed from the background; the video plays on without.
                Log.w(TAG, "no playback service", e);
            }
        }
    }

    @Override
    public void onCreate() {
        super.onCreate();
        service = this;
        audio = getSystemService(AudioManager.class);
        notifications = getSystemService(NotificationManager.class);
        PowerManager power = getSystemService(PowerManager.class);
        if (power != null) {
            wakeLock = power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "smp:playback");
            wakeLock.setReferenceCounted(false);
        }
        WifiManager wifiManager = getApplicationContext().getSystemService(WifiManager.class);
        if (wifiManager != null) {
            @SuppressWarnings("deprecation")
            int mode = Build.VERSION.SDK_INT >= 29
                    ? WifiManager.WIFI_MODE_FULL_LOW_LATENCY
                    : WifiManager.WIFI_MODE_FULL_HIGH_PERF;
            wifi = wifiManager.createWifiLock(mode, "smp:online");
            wifi.setReferenceCounted(false);
        }

        NotificationChannel channel = new NotificationChannel(
                CHANNEL, getString(R.string.playback), NotificationManager.IMPORTANCE_LOW);
        channel.setShowBadge(false);
        if (notifications != null) {
            notifications.createNotificationChannel(channel);
        }

        focusRequest = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(new AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
                        .build())
                .setOnAudioFocusChangeListener(this::focusChanged)
                .build();

        session = new MediaSession(this, TAG);
        session.setSessionActivity(openApp());
        session.setCallback(new MediaSession.Callback() {
            @Override
            public void onPlay() {
                command(PLAY, 0);
            }

            @Override
            public void onPause() {
                byUser(PAUSE);
            }

            @Override
            public void onStop() {
                byUser(STOP);
            }

            @Override
            public void onSeekTo(long ms) {
                command(SEEK_TO, ms);
            }

            @Override
            public void onFastForward() {
                command(SKIP, SKIP_MS);
            }

            @Override
            public void onRewind() {
                command(SKIP, -SKIP_MS);
            }

            @Override
            public void onSkipToNext() {
                command(NEXT, 0);
            }

            @Override
            public void onSkipToPrevious() {
                command(PREVIOUS, 0);
            }

            /** A headset's keys: tellSession() does not always announce these as possible. */
            @Override
            public boolean onMediaButtonEvent(Intent intent) {
                KeyEvent key = intent.getParcelableExtra(Intent.EXTRA_KEY_EVENT);
                int code = key == null ? 0 : key.getKeyCode();
                if (code != KeyEvent.KEYCODE_MEDIA_NEXT
                        && code != KeyEvent.KEYCODE_MEDIA_PREVIOUS) {
                    return super.onMediaButtonEvent(intent);
                }
                if (key.getAction() == KeyEvent.ACTION_DOWN && key.getRepeatCount() == 0) {
                    command(code == KeyEvent.KEYCODE_MEDIA_NEXT ? NEXT : PREVIOUS, 0);
                }
                return true;
            }

            @Override
            public void onCustomAction(String action, Bundle extras) {
                asked(action);
            }
        });
        session.setActive(true);
    }

    /** Paused or stopped by hand, perhaps during a call: not to go on after it. */
    private void byUser(int what) {
        resumeLater = false;
        command(what, 0);
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int id) {
        stopping = false;
        String action = intent == null ? null : intent.getAction();
        // Android insists on startForeground after startForegroundService, even
        // when an action intent arrives or the video was closed in the meantime.
        if (!foregrounded) {
            foreground();
        }
        if (action == null) {
            apply();
        } else {
            asked(action);
        }
        return START_NOT_STICKY;
    }

    /** One of the buttons. */
    private void asked(String action) {
        switch (action) {
            case BACK -> command(SKIP, -SKIP_MS);
            case FORWARD -> command(SKIP, SKIP_MS);
            case "play" -> command(PLAY, 0);
            case "pause" -> byUser(PAUSE);
            case CLOSE -> byUser(STOP);
            default -> { }
        }
    }

    private void apply() {
        if (!state.open) {
            stopping = true;
            foregrounded = false;
            stopForeground(STOP_FOREGROUND_REMOVE);
            stopSelf();
            return;
        }
        boolean away = !state.away.isEmpty();
        if (away) {
            resumeLater = false;
        }
        if (state.heard()) {
            takeFocus();
        } else if (hasFocus && !resumeLater) {
            // Others may play again.
            if (audio != null) {
                audio.abandonAudioFocusRequest(focusRequest);
            }
            hasFocus = false;
        }
        if (state.heard() != noisyRegistered) {
            if (state.heard()) {
                IntentFilter filter = new IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY);
                if (Build.VERSION.SDK_INT >= 33) {
                    registerReceiver(noisy, filter, Context.RECEIVER_NOT_EXPORTED);
                } else {
                    registerReceiver(noisy, filter);
                }
            } else {
                unregisterReceiver(noisy);
            }
            noisyRegistered = state.heard();
        }
        // (The TV gets the file from this phone.)
        if (wakeLock != null) {
            if (state.playing || away) {
                wakeLock.acquire(WAKE_TIMEOUT_MS);
            } else if (wakeLock.isHeld()) {
                wakeLock.release();
            }
        }
        if (wifi != null) {
            if ((state.playing && state.online) || away) {
                if (!wifi.isHeld()) {
                    wifi.acquire();
                }
            } else if (wifi.isHeld()) {
                wifi.release();
            }
        }

        session.setMetadata(new MediaMetadata.Builder()
                .putString(MediaMetadata.METADATA_KEY_TITLE, state.title)
                .putString(MediaMetadata.METADATA_KEY_ARTIST, under())
                .putLong(MediaMetadata.METADATA_KEY_DURATION, state.live ? -1 : state.duration)
                .build());
        tellVolume();
        tellSession();
        if (!foregrounded || !looks().equals(shown)) {
            foreground();
        }
    }

    /** The volume keys work the TV while it plays. */
    private void tellVolume() {
        if (state.away.isEmpty()) {
            if (volume != null) {
                volume = null;
                session.setPlaybackToLocal(new AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA).build());
            }
        } else if (volume == null) {
            volume = new VolumeProvider(
                    VolumeProvider.VOLUME_CONTROL_ABSOLUTE, 100, state.volume) {
                @Override
                public void onSetVolumeTo(int to) {
                    set(to);
                }

                @Override
                public void onAdjustVolume(int step) {
                    if (step != 0) {
                        set(getCurrentVolume() + step * 5);
                    }
                }

                private void set(int to) {
                    int now = Math.max(0, Math.min(100, to));
                    setCurrentVolume(now);
                    command(VOLUME, now);
                }
            };
            session.setPlaybackToRemote(volume);
        } else if (volume.getCurrentVolume() != state.volume) {
            volume.setCurrentVolume(state.volume);
        }
    }

    private void tellSession() {
        long actions = PlaybackState.ACTION_PLAY | PlaybackState.ACTION_PAUSE
                | PlaybackState.ACTION_PLAY_PAUSE | PlaybackState.ACTION_STOP;
        if (!state.live) {
            actions |= PlaybackState.ACTION_SEEK_TO | PlaybackState.ACTION_FAST_FORWARD
                    | PlaybackState.ACTION_REWIND;
        }
        // For the buttons in the small window. In Android's media controls
        // they would push out Close.
        if ((floating || state.live) && state.next) {
            actions |= PlaybackState.ACTION_SKIP_TO_NEXT;
        }
        if ((floating || state.live) && state.previous) {
            actions |= PlaybackState.ACTION_SKIP_TO_PREVIOUS;
        }
        PlaybackState.Builder now = new PlaybackState.Builder().setActions(actions);
        if (!state.live) {
            now.addCustomAction(BACK, getString(R.string.back_10), android.R.drawable.ic_media_rew)
                    .addCustomAction(FORWARD, getString(R.string.forward_10),
                            android.R.drawable.ic_media_ff);
        }
        session.setPlaybackState(now
                .addCustomAction(CLOSE, getString(R.string.close),
                        android.R.drawable.ic_menu_close_clear_cancel)
                // Android counts on from here by itself.
                .setState(state.playing ? PlaybackState.STATE_PLAYING : PlaybackState.STATE_PAUSED,
                        state.position, state.playing ? state.speed : 0f, state.at)
                .build());
    }

    private void takeFocus() {
        resumeLater = false;
        if (hasFocus || audio == null) {
            return;
        }
        hasFocus = audio.requestAudioFocus(focusRequest)
                == AudioManager.AUDIOFOCUS_REQUEST_GRANTED;
        if (!hasFocus) {
            // During a call, for one.
            command(PAUSE, 0);
        }
    }

    private void focusChanged(int change) {
        switch (change) {
            case AudioManager.AUDIOFOCUS_GAIN -> {
                hasFocus = true;
                if (resumeLater) {
                    resumeLater = false;
                    command(PLAY, 0);
                }
            }
            case AudioManager.AUDIOFOCUS_LOSS -> {
                hasFocus = false;
                resumeLater = false;
                command(PAUSE, 0);
            }
            case AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> {
                hasFocus = false;
                resumeLater = resumeLater || state.playing;
                command(PAUSE, 0);
            }
            // For a short sound Android makes us quieter by itself.
            default -> { }
        }
    }

    /** Headphones were pulled out: don't go on through the speaker. */
    private final BroadcastReceiver noisy = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            byUser(PAUSE);
        }
    };

    /** What the notification depends on. */
    private String looks() {
        return state.playing + " " + state.live + " " + under() + "\n" + state.title;
    }

    /** The second line. */
    private String under() {
        if (state.away.isEmpty()) {
            return state.from;
        }
        String on = getString(R.string.on_device, state.away);
        return state.from.isEmpty() ? on : state.from + " · " + on;
    }

    private void foreground() {
        shown = looks();
        Notification.Builder n = new Notification.Builder(this, CHANNEL)
                .setSmallIcon(R.drawable.ic_notification)
                .setContentTitle(state.title)
                .setContentText(under().isEmpty() ? null : under())
                .setContentIntent(openApp())
                .setVisibility(Notification.VISIBILITY_PUBLIC)
                .setShowWhen(false)
                .setOngoing(state.playing)
                .setDeleteIntent(intentFor(CLOSE));
        Notification.Action pause = state.playing
                ? action("pause", R.string.pause, android.R.drawable.ic_media_pause)
                : action("play", R.string.play, android.R.drawable.ic_media_play);
        Notification.Action close =
                action(CLOSE, R.string.close, android.R.drawable.ic_menu_close_clear_cancel);
        Notification.MediaStyle style = new Notification.MediaStyle()
                .setMediaSession(session.getSessionToken());
        if (state.live) {
            n.addAction(pause).addAction(close)
                    .setStyle(style.setShowActionsInCompactView(0, 1));
        } else {
            n.addAction(action(BACK, R.string.back_10, android.R.drawable.ic_media_rew))
                    .addAction(pause)
                    .addAction(action(
                            FORWARD, R.string.forward_10, android.R.drawable.ic_media_ff))
                    .addAction(close)
                    .setStyle(style.setShowActionsInCompactView(0, 1, 2));
        }
        Notification notification = n.build();
        if (!foregrounded) {
            if (Build.VERSION.SDK_INT >= 29) {
                startForeground(NOTIFICATION, notification,
                        ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK);
            } else {
                startForeground(NOTIFICATION, notification);
            }
            foregrounded = true;
        } else if (notifications != null) {
            notifications.notify(NOTIFICATION, notification);
        }
    }

    private Notification.Action action(String name, int label, int icon) {
        return new Notification.Action.Builder(
                Icon.createWithResource(this, icon), getString(label), intentFor(name)).build();
    }

    private PendingIntent intentFor(String action) {
        Intent intent = new Intent(this, PlaybackService.class).setAction(action);
        if (Build.VERSION.SDK_INT >= 26) {
            return PendingIntent.getForegroundService(
                    this, 0, intent, PendingIntent.FLAG_IMMUTABLE);
        }
        return PendingIntent.getService(this, 0, intent, PendingIntent.FLAG_IMMUTABLE);
    }

    private PendingIntent openApp() {
        return PendingIntent.getActivity(this, 0,
                new Intent(this, MainActivity.class), PendingIntent.FLAG_IMMUTABLE);
    }

    /** The app was swiped away from the recent ones. */
    @Override
    public void onTaskRemoved(Intent intent) {
        if (state.open) {
            command(STOP, 0);
        }
        stopping = true;
        foregrounded = false;
        stopForeground(STOP_FOREGROUND_REMOVE);
        stopSelf();
    }

    @Override
    public void onDestroy() {
        service = null;
        stopping = true;
        foregrounded = false;
        if (noisyRegistered) {
            unregisterReceiver(noisy);
            noisyRegistered = false;
        }
        if (audio != null) {
            audio.abandonAudioFocusRequest(focusRequest);
        }
        if (wakeLock != null && wakeLock.isHeld()) {
            wakeLock.release();
        }
        if (wifi != null && wifi.isHeld()) {
            wifi.release();
        }
        session.release();
        super.onDestroy();
        // A video opened while this one was going away.
        if (state.open) {
            State s = state;
            update(getApplicationContext(), true, s.playing, s.position, s.duration, s.title,
                    s.from, s.online, s.live, s.next, s.previous, s.speed, s.away, s.volume);
        }
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
