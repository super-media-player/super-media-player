package io.github.super_media_player;

import android.Manifest;
import android.app.NativeActivity;
import android.app.PictureInPictureParams;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ComponentName;
import android.content.ContentUris;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.content.res.Resources;
import android.database.ContentObserver;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.Rect;
import android.media.AudioManager;
import android.net.Uri;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.os.SystemClock;
import android.provider.MediaStore;
import android.provider.OpenableColumns;
import android.provider.Settings;
import android.telephony.TelephonyManager;
import android.util.Log;
import android.util.Rational;
import android.util.Size;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.Arrays;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;

/** What the app needs from Android and can only get in Java. The rest is in Rust (src/). */
public class MainActivity extends NativeActivity {
    private static final String TAG = "smp";
    private static final int PICK = 1;
    private static final int ALLOW_VIDEOS = 2;
    private static final int PICK_SUBTITLES = 3;
    private static final int ALLOW_NOTIFICATIONS = 4;

    // May the app see the phone's videos? (src/app.rs has the same numbers.)
    private static final int NONE = 0;
    private static final int CHOSEN = 1;
    private static final int ALL = 2;

    private static final Uri VIDEOS = MediaStore.Video.Media.EXTERNAL_CONTENT_URI;
    /** Wide enough for the list on a sharp screen. */
    private static final Size THUMBNAIL = new Size(360, 202);

    static {
        // NativeActivity loads the library too, but only this lets Java find opened().
        System.loadLibrary("super_media_player");
    }

    /**
     * Hand something to play to the app (src/platform.rs). Either `fd` is an open file descriptor
     * (>= 0) or `url` is a web address. The key tells it apart from others; the id is its number in
     * the list of videos, or NO_ID.
     */
    private static native void opened(int fd, String url, String name, String key, long id);

    /** Hand over the text of a playlist file. */
    private static native void playlist(String name, String text);

    /**
     * Hand over the subtitle file that was chosen. No name: none was. Null: it can't be read.
     */
    private static native void subtitles(String name, byte[] file);

    private static final long NO_ID = -1;
    private static final Pattern PLAYLIST =
            Pattern.compile("(?i)(.*)\\.(m3u8?|pls|xspf)");
    /** No playlist of links is longer. */
    private static final int MOST_PLAYLIST = 4 * 1024 * 1024;
    private static final Pattern LINK = Pattern.compile("https?://\\S+");
    private static final int MOST_TEXT = 8 * 1024 * 1024;
    /** Those made of pictures are large. */
    private static final int MOST_SUBTITLES = 64 * 1024 * 1024;

    // What floating() reports.
    private static final int FULL = 0;
    private static final int FLOATING = 1;
    private static final int CLOSED = 2;

    /** The small window over other apps came, went or was closed. */
    private static native void floating(int state);

    /** What the app may see, and the phone's videos (src/library.rs reads the lines). */
    private static native void videos(int access, String list);

    /** The picture of a video: RGBA. Empty when there is none. */
    private static native void thumbnail(long id, int width, int height, byte[] pixels);

    private final Handler main = new Handler(Looper.getMainLooper());
    private final ExecutorService lister = Executors.newSingleThreadExecutor();
    private final ExecutorService thumbnails = Executors.newFixedThreadPool(2);
    private final Runnable list = () -> lister.execute(this::listVideos);
    /** Videos came or went, often many at once: look when it is quiet again. */
    private final ContentObserver videosChanged = new ContentObserver(main) {
        @Override
        public void onChange(boolean self) {
            main.removeCallbacks(list);
            main.postDelayed(list, 700);
        }
    };
    private long askedAt;
    private boolean explained;
    private boolean mayFloat;
    private PictureInPictureParams floatingParams;
    private boolean stopped;
    /** Our own file picker or the settings are in front: not a reason to float. */
    private boolean busyElsewhere;
    private boolean askedNotifications;
    private final Object multicastGuard = new Object();
    private WifiManager.MulticastLock multicastLock;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        // Not again when Android restores the app.
        if (state == null) {
            openFrom(getIntent());
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        openFrom(intent);
    }

    @Override
    protected void onStart() {
        super.onStart();
        stopped = false;
        getContentResolver().registerContentObserver(VIDEOS, true, videosChanged);
    }

    @Override
    protected void onResume() {
        super.onResume();
        busyElsewhere = false;
        // Also after the permission was changed in the settings.
        list.run();
    }

    @Override
    protected void onStop() {
        stopped = true;
        getContentResolver().unregisterContentObserver(videosChanged);
        main.removeCallbacks(list);
        super.onStop();
    }

    @Override
    protected void onDestroy() {
        // The process ends with the window (src/lib.rs). Android would start
        // a service that is still there again, with nothing to play.
        setMulticast(false);
        stopService(new Intent(this, PlaybackService.class));
        super.onDestroy();
    }

    /** "Open with" from another app. */
    private void openFrom(Intent intent) {
        if (intent != null && Intent.ACTION_VIEW.equals(intent.getAction())) {
            open(intent.getData(), NO_ID);
        } else if (intent != null && Intent.ACTION_SEND.equals(intent.getAction())) {
            Uri file = sentFile(intent);
            if (file != null) {
                open(file, NO_ID);
                return;
            }
            String text = intent.getStringExtra(Intent.EXTRA_TEXT);
            text = text == null ? "" : text.trim();
            Matcher link = LINK.matcher(text);
            if (link.find()) {
                // As share() below sends a station: its name, then the link.
                String before = text.substring(0, link.start());
                boolean named = link.end() == text.length() && before.endsWith("\n")
                        && before.trim().indexOf('\n') < 0;
                opened(-1, link.group(), named ? before.trim() : "", link.group(), NO_ID);
            }
        }
    }

    @SuppressWarnings("deprecation")
    private static Uri sentFile(Intent intent) {
        return Build.VERSION.SDK_INT >= 33
                ? intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri.class)
                : intent.getParcelableExtra(Intent.EXTRA_STREAM);
    }

    /** Called from Rust. */
    public void pickPlaylist() {
        // Android knows playlists by many kinds, or by none: show all files.
        pick(PICK, new String[] {"*/*"});
    }

    /** Called from Rust. */
    public void pickVideo() {
        pick(PICK, new String[] {"video/*", "audio/*"});
    }

    /** Called from Rust; the answer is subtitles(). */
    public void pickSubtitles() {
        // As for playlists.
        pick(PICK_SUBTITLES, new String[] {"*/*"});
    }

    private void pick(int request, String[] types) {
        runOnUiThread(() -> {
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                    .addCategory(Intent.CATEGORY_OPENABLE)
                    .setType("*/*")
                    .putExtra(Intent.EXTRA_MIME_TYPES, types);
            busyElsewhere = true;
            try {
                startActivityForResult(intent, request);
            } catch (ActivityNotFoundException e) {
                busyElsewhere = false;
                Log.e(TAG, "no file picker", e);
                if (request == PICK_SUBTITLES) {
                    subtitles("", null);
                }
            }
        });
    }

    private boolean allowed(String permission) {
        return checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED;
    }

    private static String videoPermission() {
        return Build.VERSION.SDK_INT >= 33
                ? Manifest.permission.READ_MEDIA_VIDEO
                : Manifest.permission.READ_EXTERNAL_STORAGE;
    }

    private int access() {
        if (allowed(videoPermission())) {
            return ALL;
        }
        // Android 14 lets people choose single videos.
        return Build.VERSION.SDK_INT >= 34
                && allowed(Manifest.permission.READ_MEDIA_VISUAL_USER_SELECTED) ? CHOSEN : NONE;
    }

    /** Called from Rust: ask to see the phone's videos, or more of them. */
    public void allowVideos() {
        runOnUiThread(() -> {
            busyElsewhere = true;
            askedAt = SystemClock.elapsedRealtime();
            explained = shouldShowRequestPermissionRationale(videoPermission());
            requestPermissions(Build.VERSION.SDK_INT >= 34
                    ? new String[] {videoPermission(),
                            Manifest.permission.READ_MEDIA_VISUAL_USER_SELECTED}
                    : new String[] {videoPermission()}, ALLOW_VIDEOS);
        });
    }

    @Override
    public void onRequestPermissionsResult(int request, String[] permissions, int[] results) {
        super.onRequestPermissionsResult(request, permissions, results);
        if (request == ALLOW_NOTIFICATIONS) {
            busyElsewhere = false;
            return;
        }
        if (request != ALLOW_VIDEOS) {
            return;
        }
        list.run();
        // After two refusals Android says no by itself, at once and without
        // showing anything. Then only the settings can change it.
        boolean atOnce = SystemClock.elapsedRealtime() - askedAt < 400;
        if (access() == NONE && atOnce && !explained
                && !shouldShowRequestPermissionRationale(videoPermission())) {
            busyElsewhere = true;
            try {
                startActivity(new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                        Uri.fromParts("package", getPackageName(), null)));
            } catch (ActivityNotFoundException e) {
                busyElsewhere = false;
                Log.w(TAG, "no settings screen", e);
            }
        } else {
            busyElsewhere = false;
        }
    }

    private void listVideos() {
        int access = access();
        StringBuilder lines = new StringBuilder();
        if (access != NONE) {
            String[] columns = {
                MediaStore.Video.Media._ID, MediaStore.Video.Media.SIZE,
                MediaStore.Video.Media.DURATION, MediaStore.Video.Media.DATE_ADDED,
                MediaStore.Video.Media.BUCKET_DISPLAY_NAME, MediaStore.Video.Media.DISPLAY_NAME};
            try (Cursor c = getContentResolver().query(VIDEOS, columns, null, null, null)) {
                while (c != null && c.moveToNext()) {
                    for (int i = 0; i < 4; i++) {
                        lines.append(c.getLong(i)).append('\t');
                    }
                    lines.append(oneLine(c.getString(4)).replace('\t', ' ')).append('\t')
                            .append(oneLine(c.getString(5))).append('\n');
                }
            } catch (RuntimeException e) {
                // The permission was just taken away, or a card pulled out.
                Log.w(TAG, "can't list the videos", e);
            }
        }
        videos(access, lines.toString());
    }

    private static String oneLine(String text) {
        return text == null ? "" : text.replace('\n', ' ').replace('\r', ' ');
    }

    /** Called from Rust. */
    public void openVideo(long id) {
        open(ContentUris.withAppendedId(VIDEOS, id), id);
    }

    /** Called from Rust; the answer is thumbnail(). */
    public void loadThumbnail(long id) {
        thumbnails.execute(() -> {
            Bitmap raw = null;
            Bitmap picture = null;
            int width = 0;
            int height = 0;
            byte[] pixels = new byte[0];
            try {
                raw = Build.VERSION.SDK_INT >= 29
                        ? getContentResolver().loadThumbnail(
                                ContentUris.withAppendedId(VIDEOS, id), THUMBNAIL, null)
                        : MediaStore.Video.Thumbnails.getThumbnail(getContentResolver(), id,
                                MediaStore.Video.Thumbnails.MINI_KIND, null);
                if (raw != null) {
                    if (raw.getConfig() != Bitmap.Config.ARGB_8888) {
                        picture = raw.copy(Bitmap.Config.ARGB_8888, false);
                    } else {
                        picture = raw;
                        raw = null;
                    }
                }
                if (picture != null) {
                    pixels = new byte[picture.getByteCount()];
                    picture.copyPixelsToBuffer(ByteBuffer.wrap(pixels));
                    width = picture.getWidth();
                    height = picture.getHeight();
                }
            } catch (Exception e) {
                Log.i(TAG, "no picture of video " + id + ": " + e);
                width = 0;
                height = 0;
                pixels = new byte[0];
            } finally {
                if (raw != null && !raw.isRecycled()) {
                    raw.recycle();
                }
                if (picture != null && !picture.isRecycled()) {
                    picture.recycle();
                }
            }
            thumbnail(id, width, height, pixels);
        });
    }

    /** Called from Rust. */
    public void leave() {
        runOnUiThread(() -> moveTaskToBack(true));
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request == PICK && result == RESULT_OK && data != null) {
            open(data.getData(), NO_ID);
        } else if (request == PICK_SUBTITLES) {
            readSubtitles(result == RESULT_OK && data != null ? data.getData() : null);
        }
    }

    private void readSubtitles(Uri uri) {
        if (uri == null) {
            subtitles("", null);
            return;
        }
        // Not on the window's thread, as in open().
        new Thread(() -> {
            byte[] file = null;
            try (InputStream in = getContentResolver().openInputStream(uri)) {
                file = in == null ? null : readAll(in, MOST_SUBTITLES);
            } catch (Exception e) {
                Log.e(TAG, "can't read the subtitles", e);
            }
            subtitles(nameOf(uri), file);
        }, "read-subtitles").start();
    }

    /** Called from Rust: whether leaving the app leaves a small window. The picture's size. */
    public void setFloating(boolean allowed, int width, int height) {
        runOnUiThread(() -> {
            boolean supported = getPackageManager().hasSystemFeature(
                    PackageManager.FEATURE_PICTURE_IN_PICTURE);
            mayFloat = allowed && supported;
            if (!supported) {
                return;
            }
            PictureInPictureParams.Builder params = new PictureInPictureParams.Builder();
            if (width > 0 && height > 0) {
                // Android takes nothing wider or narrower.
                double shape = Math.max(1 / 2.39, Math.min(2.39, (double) width / height));
                params.setAspectRatio(new Rational((int) Math.round(shape * 1000), 1000));
                View window = getWindow().getDecorView();
                double scale = Math.min((double) window.getWidth() / width,
                        (double) window.getHeight() / height);
                int w = (int) (width * scale);
                int h = (int) (height * scale);
                if (w > 0 && h > 0 && !isInPictureInPictureMode()) {
                    // Where the picture is, for a smooth start.
                    int x = (window.getWidth() - w) / 2;
                    int y = (window.getHeight() - h) / 2;
                    params.setSourceRectHint(new Rect(x, y, x + w, y + h));
                }
            }
            if (Build.VERSION.SDK_INT >= 31) {
                params.setAutoEnterEnabled(mayFloat);
            }
            floatingParams = params.build();
            try {
                setPictureInPictureParams(floatingParams);
            } catch (RuntimeException e) {
                mayFloat = false;
                Log.w(TAG, "no small window", e);
            }
        });
    }

    /** Before Android 12 the app has to ask for the small window itself. */
    @Override
    protected void onUserLeaveHint() {
        super.onUserLeaveHint();
        if (Build.VERSION.SDK_INT < 31 && mayFloat && !busyElsewhere) {
            try {
                enterPictureInPictureMode(floatingParams);
            } catch (RuntimeException e) {
                Log.w(TAG, "no small window", e);
            }
        }
    }

    @Override
    public void onPictureInPictureModeChanged(boolean now, Configuration config) {
        super.onPictureInPictureModeChanged(now, config);
        PlaybackService.setFloating(now);
        // Closed with its cross, the app is already stopped; enlarged, it is not.
        floating(now ? FLOATING : stopped ? CLOSED : FULL);
    }

    private void open(Uri uri, long id) {
        if (uri == null) {
            return;
        }
        String scheme = uri.getScheme();
        String lower = scheme == null ? "" : scheme.toLowerCase(Locale.ROOT);
        if ("http".equals(lower) || "https".equals(lower)) {
            opened(-1, uri.toString(), "", uri.toString(), NO_ID);
            return;
        }
        if (!"content".equals(lower)) {
            Log.w(TAG, "rejected URI scheme: " + scheme);
            opened(-1, "", "", "", NO_ID);
            return;
        }
        String pkg = getPackageName();
        String authority = uri.getAuthority();
        String host = uri.getHost();
        if ((authority != null && authority.startsWith(pkg))
                || (host != null && host.startsWith(pkg))) {
            Log.w(TAG, "rejected internal content URI");
            opened(-1, "", "", "", NO_ID);
            return;
        }
        // Files in the cloud are fetched here: not on the window's thread.
        new Thread(() -> {
            try {
                String name = nameOf(uri);
                Matcher list = PLAYLIST.matcher(name);
                if (list.matches() || isPlaylist(getContentResolver().getType(uri))) {
                    try (InputStream in = getContentResolver().openInputStream(uri)) {
                        if (in == null) {
                            Log.e(TAG, "can't read playlist stream");
                            opened(-1, "", "", "", NO_ID);
                            return;
                        }
                        byte[] text = readAll(in, MOST_PLAYLIST);
                        playlist(list.matches() ? list.group(1) : name,
                                new String(text, StandardCharsets.UTF_8));
                    }
                    return;
                }
                ParcelFileDescriptor file = getContentResolver().openFileDescriptor(uri, "r");
                if (file == null) {
                    opened(-1, "", "", "", NO_ID);
                    return;
                }
                String key = name + " " + file.getStatSize();
                // mpv closes it.
                opened(file.detachFd(), "", name, key, id);
            } catch (Exception e) {
                Log.e(TAG, "can't open the file", e);
                opened(-1, "", "", "", NO_ID);
            }
        }, "open-file").start();
    }

    private static boolean isPlaylist(String type) {
        return type != null && (type.toLowerCase(Locale.ROOT).contains("mpegurl")
                || type.equals("audio/x-scpls") || type.equals("application/xspf+xml"));
    }

    private String nameOf(Uri uri) {
        String[] columns = {OpenableColumns.DISPLAY_NAME};
        try (Cursor c = getContentResolver().query(uri, columns, null, null, null)) {
            if (c != null && c.moveToFirst() && !c.isNull(0)) {
                return c.getString(0);
            }
        } catch (Exception e) {
            Log.w(TAG, "no name for the file", e);
        }
        String last = uri.getLastPathSegment();
        return last == null ? "Video" : last;
    }

    /** Called from Rust: what the notification and the lock screen show. Times in ms. */
    public void setPlayback(
            boolean open, boolean playing, long position, long duration, String title,
            String from, boolean online, boolean live, boolean next, boolean previous,
            float speed, String away, int volume) {
        runOnUiThread(() -> {
            if (open && Build.VERSION.SDK_INT >= 33 && !askedNotifications
                    && !allowed(Manifest.permission.POST_NOTIFICATIONS)) {
                askedNotifications = true;
                busyElsewhere = true;
                requestPermissions(
                        new String[] {Manifest.permission.POST_NOTIFICATIONS},
                        ALLOW_NOTIFICATIONS);
            }
            PlaybackService.update(
                    getApplicationContext(), open, playing, position, duration, title, from, online,
                    live, next, previous, speed, away, volume);
        });
    }

    /** Called from Rust: hold or release a multicast lock for cast discovery. */
    public void setMulticast(boolean hold) {
        synchronized (multicastGuard) {
            if (hold) {
                if (multicastLock == null) {
                    WifiManager wifi = getApplicationContext()
                            .getSystemService(WifiManager.class);
                    if (wifi == null) {
                        return;
                    }
                    multicastLock = wifi.createMulticastLock("smp:cast");
                    multicastLock.setReferenceCounted(false);
                }
                if (!multicastLock.isHeld()) {
                    try {
                        multicastLock.acquire();
                    } catch (SecurityException e) {
                        Log.w(TAG, "no multicast lock", e);
                    }
                }
            } else if (multicastLock != null && multicastLock.isHeld()) {
                multicastLock.release();
            }
        }
    }

    /**
     * Called from Rust, on a thread of its own: get a web page. Gives "+" and the text, or "-" and
     * what went wrong.
     */
    public String fetch(String url, String agent) {
        HttpURLConnection web = null;
        try {
            URL parsed = new URL(url);
            if (!"https".equalsIgnoreCase(parsed.getProtocol())) {
                return "-only https is allowed";
            }
            web = (HttpURLConnection) parsed.openConnection();
            web.setConnectTimeout(8_000);
            web.setReadTimeout(15_000);
            web.setRequestProperty("User-Agent", agent);
            int status = web.getResponseCode();
            if (!"https".equalsIgnoreCase(web.getURL().getProtocol())) {
                return "-redirected off https";
            }
            if (status != HttpURLConnection.HTTP_OK) {
                return "-status " + status;
            }
            try (InputStream in = web.getInputStream()) {
                return "+" + new String(readAll(in, MOST_TEXT), StandardCharsets.UTF_8);
            }
        } catch (IOException | RuntimeException e) {
            return "-" + e;
        } finally {
            if (web != null) {
                web.disconnect();
            }
        }
    }

    /** (Java's own is only in Android 13 and newer.) */
    private static byte[] readAll(InputStream in, int most) throws IOException {
        ByteArrayOutputStream all = new ByteArrayOutputStream();
        byte[] part = new byte[16_384];
        for (int n = in.read(part); n >= 0; n = in.read(part)) {
            all.write(part, 0, n);
            if (all.size() > most) {
                throw new IOException("too long");
            }
        }
        return all.toByteArray();
    }

    /** Called from Rust: where the package's libraries and programs are. */
    public String programFolder(String unused, String alsoUnused) {
        return getApplicationInfo().nativeLibraryDir;
    }

    /**
     * Called from Rust, on a thread of its own: unpack name.zip of the package into a folder, unless
     * that has the version in name.version already. Gives what went wrong, or "".
     */
    public String unpack(String name, String folder) {
        try {
            byte[] version;
            try (InputStream in = getAssets().open(name + ".version")) {
                version = readAll(in, MOST_TEXT);
            }
            File to = new File(folder);
            File done = new File(to, name + ".version");
            if (done.exists() && Arrays.equals(Files.readAllBytes(done.toPath()), version)) {
                return "";
            }
            delete(to);
            String toCanonical = to.getCanonicalPath();
            String inside = toCanonical + File.separator;
            byte[] part = new byte[65_536];
            try (ZipInputStream zip = new ZipInputStream(getAssets().open(name + ".zip"))) {
                for (ZipEntry e = zip.getNextEntry(); e != null; e = zip.getNextEntry()) {
                    File file = new File(to, e.getName());
                    String canonical = file.getCanonicalPath();
                    if (!canonical.startsWith(inside)
                            && !(e.isDirectory() && canonical.equals(toCanonical))) {
                        return "bad name " + e.getName();
                    }
                    File parent = e.isDirectory() ? file : file.getParentFile();
                    if (parent == null || (!parent.isDirectory() && !parent.mkdirs())) {
                        return "can't make " + parent;
                    }
                    if (e.isDirectory()) {
                        continue;
                    }
                    try (FileOutputStream out = new FileOutputStream(file)) {
                        for (int n = zip.read(part); n >= 0; n = zip.read(part)) {
                            out.write(part, 0, n);
                        }
                    }
                }
            }
            // Last: without it everything is unpacked again.
            Files.write(done.toPath(), version);
            return "";
        } catch (IOException | RuntimeException e) {
            return e.toString();
        }
    }

    private static void delete(File file) throws IOException {
        // (Not into links: they are deleted, not followed.)
        File[] inside = Files.isSymbolicLink(file.toPath()) ? null : file.listFiles();
        if (inside != null) {
            for (File f : inside) {
                delete(f);
            }
        }
        Files.deleteIfExists(file.toPath());
    }

    /** Called from Rust: the code and the name of the country the phone is in. */
    public String country(String unused, String alsoUnused) {
        TelephonyManager phone = getSystemService(TelephonyManager.class);
        String code = phone == null ? "" : phone.getNetworkCountryIso();
        if (code == null || code.length() != 2) {
            code = Locale.getDefault().getCountry();
        }
        if (code.length() != 2) {
            return "\t";
        }
        return code + "\t" + new Locale("", code).getDisplayCountry(Locale.ENGLISH);
    }

    /** Called from Rust: all countries, as country() gives one, a line each. */
    public String countries(String unused, String alsoUnused) {
        StringBuilder all = new StringBuilder();
        for (String code : Locale.getISOCountries()) {
            all.append(code).append('\t')
                    .append(new Locale("", code).getDisplayCountry(Locale.ENGLISH)).append('\n');
        }
        return all.toString();
    }

    private void send(Intent intent, String title) {
        runOnUiThread(() -> {
            busyElsewhere = true;
            try {
                // Not back to this app; when it is the only one, Android would not even ask.
                startActivity(Intent.createChooser(intent, title)
                        .putExtra(Intent.EXTRA_EXCLUDE_COMPONENTS, new ComponentName[] {
                            new ComponentName(this, MainActivity.class)}));
            } catch (RuntimeException e) {
                busyElsewhere = false;
                Log.e(TAG, "can't share", e);
            }
        });
    }

    /** Called from Rust: let the user send a text with any app. */
    public String share(String title, String text) {
        send(new Intent(Intent.ACTION_SEND).setType("text/plain")
                .putExtra(Intent.EXTRA_SUBJECT, title).putExtra(Intent.EXTRA_TEXT, text), title);
        return "";
    }

    private static Intent file(Uri uri, String type, String name) {
        Intent intent = new Intent(Intent.ACTION_SEND).setType(type)
                .putExtra(Intent.EXTRA_STREAM, uri).putExtra(Intent.EXTRA_SUBJECT, name)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        // The chooser passes the permission on only with this.
        intent.setClipData(ClipData.newRawUri(name, uri));
        return intent;
    }

    /** Called from Rust: the same for a playlist file. Gives what went wrong, or "". */
    public String shareFile(String path, String name) {
        try {
            File folder = ShareProvider.folder(this);
            if (!folder.isDirectory() && !folder.mkdirs()) {
                return "no folder";
            }
            File from = new File(path);
            File copy = new File(folder, from.getName());
            Files.copy(from.toPath(), copy.toPath(), StandardCopyOption.REPLACE_EXISTING);
            String kept = copy.getName();
            lister.execute(() -> pruneOldShares(folder, kept));
            send(file(ShareProvider.address(this, copy), ShareProvider.TYPE, name), name);
            return "";
        } catch (IOException | RuntimeException e) {
            return e.toString();
        }
    }

    private static void pruneOldShares(File folder, String kept) {
        File[] files = folder.listFiles();
        if (files == null) {
            return;
        }
        long cutoff = System.currentTimeMillis() - 3_600_000L;
        for (File f : files) {
            if (!f.getName().equals(kept) && f.lastModified() < cutoff) {
                try {
                    delete(f);
                } catch (IOException e) {
                    Log.w(TAG, "can't prune old share " + f.getName(), e);
                }
            }
        }
    }

    /** Called from Rust: the same for one of the phone's videos. */
    public String shareVideo(String id, String name) {
        Uri uri = ContentUris.withAppendedId(VIDEOS, Long.parseLong(id));
        String type = getContentResolver().getType(uri);
        send(file(uri, type == null ? "video/*" : type, name), name);
        return "";
    }

    /** Called from Rust: open a web page in the browser. */
    public String browse(String url, String unused) {
        runOnUiThread(() -> {
            busyElsewhere = true;
            try {
                // Only browsers: this app opens links too.
                startActivity(Intent.makeMainSelectorActivity(
                        Intent.ACTION_MAIN, Intent.CATEGORY_APP_BROWSER).setData(Uri.parse(url)));
            } catch (RuntimeException e) {
                Log.w(TAG, "no browser, asking for another app: " + e);
                try {
                    // Android says so when there is none.
                    startActivity(Intent.createChooser(
                            new Intent(Intent.ACTION_VIEW, Uri.parse(url)), null)
                            .putExtra(Intent.EXTRA_EXCLUDE_COMPONENTS,
                                    new ComponentName[] {getComponentName()}));
                } catch (ActivityNotFoundException e2) {
                    busyElsewhere = false;
                    Log.e(TAG, "no app for link", e2);
                } catch (RuntimeException e2) {
                    busyElsewhere = false;
                    Log.e(TAG, "can't open link", e2);
                }
            }
        });
        return "";
    }

    /** Called from Rust: 0 the screen turns with the phone, 1 stays wide, 2 stays upright. */
    public float turn(float how) {
        runOnUiThread(() -> setRequestedOrientation(how == 1
                ? ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                : how == 2 ? ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                : ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED));
        return how;
    }

    /** Called from Rust: set the phone's volume (0 to 1) unless negative. The volume now. */
    public float volume(float to) {
        AudioManager audio = getSystemService(AudioManager.class);
        if (audio == null) {
            return to >= 0 ? to : 1.0f;
        }
        int stream = AudioManager.STREAM_MUSIC;
        int most = Math.max(1, audio.getStreamMaxVolume(stream));
        int step = Math.round(to * most);
        try {
            if (to >= 0 && step != audio.getStreamVolume(stream)) {
                audio.setStreamVolume(stream, step, 0);
            }
        } catch (SecurityException e) {
            Log.w(TAG, "can't change the volume", e);
        }
        return (float) audio.getStreamVolume(stream) / most;
    }

    /**
     * Called from Rust: set this window's brightness (0 to 1), or -2 for the phone's own. With -1
     * only gives back the phone's own. Squared: the eye sees small differences in the dark.
     */
    public float brightness(float to) {
        if (to == -1) {
            // Not 255 on every phone.
            int id = Resources.getSystem().getIdentifier(
                    "config_screenBrightnessSettingMaximum", "integer", "android");
            int most = id == 0 ? 255 : Math.max(1, Resources.getSystem().getInteger(id));
            int now = Settings.System.getInt(
                    getContentResolver(), Settings.System.SCREEN_BRIGHTNESS, most / 4);
            return (float) Math.sqrt(Math.max(0, Math.min(1, (double) now / most)));
        }
        runOnUiThread(() -> {
            WindowManager.LayoutParams window = getWindow().getAttributes();
            // Some screens go dark at 0.
            window.screenBrightness = to < 0
                    ? WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE
                    : Math.max(0.005f, to * to);
            getWindow().setAttributes(window);
        });
        return to;
    }

    /** Called from Rust: keep the screen on, and hide the system bars. */
    public void setScreen(boolean keepOn, boolean hideBars) {
        runOnUiThread(() -> {
            int on = WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON;
            if (keepOn) {
                getWindow().addFlags(on);
            } else {
                getWindow().clearFlags(on);
            }
            if (Build.VERSION.SDK_INT >= 30) {
                WindowInsetsController bars = getWindow().getInsetsController();
                if (bars == null) {
                    return;
                }
                bars.setSystemBarsBehavior(
                        WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                if (hideBars) {
                    bars.hide(WindowInsets.Type.systemBars());
                } else {
                    bars.show(WindowInsets.Type.systemBars());
                }
            } else {
                int layout = View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                        | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                        | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION;
                int hidden = View.SYSTEM_UI_FLAG_FULLSCREEN
                        | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                        | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY;
                getWindow().getDecorView().setSystemUiVisibility(
                        hideBars ? layout | hidden : layout);
            }
        });
    }
}
