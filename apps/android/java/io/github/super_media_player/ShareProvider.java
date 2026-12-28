package io.github.super_media_player;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.util.List;

/**
 * Lets the app that the user shares a playlist with read that one file. The files are copies in
 * their own folder; nothing else of the app can be reached through here.
 */
public class ShareProvider extends ContentProvider {
    static final String TYPE = "application/x-mpegurl";

    static File folder(Context context) {
        return new File(context.getCacheDir(), "shared");
    }

    static Uri address(Context context, File file) {
        return new Uri.Builder().scheme("content").authority(context.getPackageName() + ".share")
                .appendPath(file.getName()).build();
    }

    private File file(Uri uri) throws FileNotFoundException {
        Context context = getContext();
        if (context == null) {
            throw new FileNotFoundException("not shared");
        }
        List<String> path = uri.getPathSegments();
        // (A name with a slash in it would lead out of the folder.)
        if (path.size() == 1 && !path.get(0).contains("/") && !path.get(0).startsWith(".")) {
            File folder = folder(context);
            File file = new File(folder, path.get(0));
            try {
                String inside = folder.getCanonicalPath() + File.separator;
                if (file.getCanonicalPath().startsWith(inside) && file.isFile()) {
                    return file;
                }
            } catch (IOException e) {
                throw new FileNotFoundException("not shared");
            }
        }
        throw new FileNotFoundException("not shared");
    }

    @Override
    public boolean onCreate() {
        return true;
    }

    @Override
    public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        if (!"r".equals(mode)) {
            throw new SecurityException("read-only provider");
        }
        return ParcelFileDescriptor.open(file(uri), ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override
    public Cursor query(Uri uri, String[] columns, String where, String[] args, String order) {
        if (columns == null) {
            columns = new String[] {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE};
        }
        MatrixCursor answer = new MatrixCursor(columns, 1);
        try {
            File file = file(uri);
            Object[] row = new Object[columns.length];
            for (int i = 0; i < columns.length; i++) {
                if (OpenableColumns.DISPLAY_NAME.equals(columns[i])) {
                    row[i] = file.getName();
                } else if (OpenableColumns.SIZE.equals(columns[i])) {
                    row[i] = file.length();
                }
            }
            answer.addRow(row);
        } catch (FileNotFoundException e) {
            // No row.
        }
        return answer;
    }

    @Override
    public String getType(Uri uri) {
        return TYPE;
    }

    @Override
    public Uri insert(Uri uri, ContentValues values) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int delete(Uri uri, String where, String[] args) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int update(Uri uri, ContentValues values, String where, String[] args) {
        throw new UnsupportedOperationException();
    }
}
