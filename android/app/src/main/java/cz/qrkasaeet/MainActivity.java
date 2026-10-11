package cz.qrkasaeet;

import android.app.NativeActivity;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.provider.OpenableColumns;
import java.io.ByteArrayOutputStream;
import java.io.InputStream;

/**
 * The app's only activity. NativeActivity loads the Rust library (see the
 * android.app.lib_name meta-data) and runs android_main; this subclass adds what needs an
 * activity: the system file picker and files opened with the app ("Open with").
 *
 * Files are read here and handed to Rust through the native methods below.
 */
public class MainActivity extends NativeActivity {
    static {
        // also make the library known to Java, so the native methods below resolve
        System.loadLibrary("qrkasa_app");
    }

    private static final int PICK_FILE = 0x5143;
    /** Certificates are a few kB; refuse anything absurdly large. */
    private static final int MAX_SIZE = 1 << 20;

    /** A file was chosen in the picker or opened with the app. Implemented in Rust (src/android.rs). */
    private static native void nativeFileReceived(byte[] data, String name);

    /** Reading the file failed. Implemented in Rust. */
    private static native void nativeFileError(String message);

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        if (savedInstanceState == null) {
            handleOpenWith(getIntent());
        }
    }

    /** The app is already running and a file is opened with it (launchMode singleTask). */
    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        handleOpenWith(intent);
    }

    /** Called from Rust (any thread): shows the system file picker. */
    public void pickFile() {
        runOnUiThread(() -> {
            try {
                Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
                intent.addCategory(Intent.CATEGORY_OPENABLE);
                // .p12 files come with various MIME types (or none), so show everything
                intent.setType("*/*");
                startActivityForResult(intent, PICK_FILE);
            } catch (Throwable t) {
                nativeFileError(String.valueOf(t));
            }
        });
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent result) {
        super.onActivityResult(requestCode, resultCode, result);
        if (requestCode == PICK_FILE && resultCode == RESULT_OK && result != null && result.getData() != null) {
            deliver(result.getData());
        }
    }

    private void handleOpenWith(Intent intent) {
        if (intent != null && Intent.ACTION_VIEW.equals(intent.getAction()) && intent.getData() != null) {
            deliver(intent.getData());
        }
    }

    private void deliver(Uri uri) {
        try {
            nativeFileReceived(read(uri), displayName(uri));
        } catch (Throwable t) {
            nativeFileError(String.valueOf(t));
        }
    }

    private String displayName(Uri uri) {
        String name = uri.getLastPathSegment();
        try (Cursor c = getContentResolver().query(uri, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst() && c.getString(0) != null) {
                name = c.getString(0);
            }
        } catch (Throwable ignored) {
            // keep the URI's last segment
        }
        return name != null ? name : "certificate.p12";
    }

    private byte[] read(Uri uri) throws Exception {
        try (InputStream in = getContentResolver().openInputStream(uri)) {
            if (in == null) {
                throw new Exception("cannot open the file");
            }
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buf = new byte[8192];
            int n;
            while ((n = in.read(buf)) > 0) {
                out.write(buf, 0, n);
                if (out.size() > MAX_SIZE) {
                    throw new Exception("file too large");
                }
            }
            return out.toByteArray();
        }
    }
}
