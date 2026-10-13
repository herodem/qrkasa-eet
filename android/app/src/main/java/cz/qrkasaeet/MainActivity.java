package cz.qrkasaeet;

import android.app.Dialog;
import android.app.NativeActivity;
import android.content.Intent;
import android.database.Cursor;
import android.graphics.drawable.ColorDrawable;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.provider.OpenableColumns;
import android.provider.Settings;
import android.view.Gravity;
import android.view.Window;
import android.view.WindowManager;
import android.widget.FrameLayout;
import android.widget.ImageView;
import com.google.android.gms.auth.api.identity.AuthorizationRequest;
import com.google.android.gms.auth.api.identity.AuthorizationResult;
import com.google.android.gms.auth.api.identity.Identity;
import com.google.android.gms.common.api.Scope;
import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.Collections;

/**
 * The app's only activity. NativeActivity loads the Rust library (see the
 * android.app.lib_name meta-data) and runs android_main; this subclass adds what needs an
 * activity: the system file picker, saving a file where the user chooses, files opened with
 * the app ("Open with"), the device name and the Google sign-in for the synchronisation.
 *
 * Files are read here and handed to Rust through the native methods below.
 */
public class MainActivity extends NativeActivity {
    static {
        // also make the library known to Java, so the native methods below resolve
        System.loadLibrary("qrkasa_app");
    }

    private static final int PICK_FILE = 0x5143;
    private static final int SAVE_FILE = 0x5144;
    private static final int AUTHORIZE = 0x5145;
    /** Access to the app's own hidden folder in the user's Google Drive, nothing else. */
    private static final String DRIVE_APPDATA = "https://www.googleapis.com/auth/drive.appdata";
    /** Certificates are a few kB, backups a few MB at most; refuse anything absurdly large. */
    private static final int MAX_SIZE = 32 << 20;

    /** What the picked file is for (Rust's constants in src/android.rs); "Open with" = 0. */
    private int pickPurpose;
    /** The logo on the app colour over the window until Rust draws its first frame. */
    private Dialog startCover;
    /** Content waiting for the user to choose where to save it. */
    private byte[] pendingSave;

    /**
     * A file was chosen in the picker or opened with the app. Implemented in Rust (src/android.rs).
     */
    private static native void nativeFileReceived(int purpose, byte[] data, String name);

    /** Reading the file failed. Implemented in Rust. */
    private static native void nativeFileError(String message);

    /** A file was saved (error = null) or saving failed. Implemented in Rust. */
    private static native void nativeFileSaved(String error);

    /**
     * Result of authorizeDrive: an access token, or an error ("consent" = the user has to
     * sign in / agree first). Implemented in Rust.
     */
    private static native void nativeAuthorized(String token, String error);

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        showStartCover();
        if (savedInstanceState == null) {
            handleOpenWith(getIntent());
        }
    }

    /**
     * Between the system start screen and Rust's first frame the window would be black
     * (Rust draws into it directly). A separate window with the same look – the logo on the
     * app colour – covers it until Rust calls appReady(), at most 5 s.
     */
    private void showStartCover() {
        try {
            int bg = getColor(getResources().getIdentifier("app_background", "color", getPackageName()));
            int logo = getResources().getIdentifier("ic_launcher_foreground", "mipmap", getPackageName());

            ImageView image = new ImageView(this);
            image.setImageResource(logo);
            int size = Math.round(240 * getResources().getDisplayMetrics().density);
            FrameLayout root = new FrameLayout(this);
            root.setBackgroundColor(bg);
            root.addView(image, new FrameLayout.LayoutParams(size, size, Gravity.CENTER));

            Dialog cover = new Dialog(this, android.R.style.Theme_Material_NoActionBar);
            cover.setCancelable(false);
            cover.setContentView(root);
            Window w = cover.getWindow();
            if (w != null) {
                w.setBackgroundDrawable(new ColorDrawable(bg));
                w.setLayout(WindowManager.LayoutParams.MATCH_PARENT, WindowManager.LayoutParams.MATCH_PARENT);
                w.setWindowAnimations(0);
                w.setStatusBarColor(bg);
                w.setNavigationBarColor(bg);
            }
            cover.show();
            startCover = cover;
            root.postDelayed(this::appReady, 5000);
        } catch (Throwable ignored) {
            // without the cover the start just shows black for a moment
        }
    }

    /** Called from Rust (any thread) after its first frame: the cover goes. */
    public void appReady() {
        runOnUiThread(() -> {
            if (startCover != null) {
                try {
                    startCover.dismiss();
                } catch (Throwable ignored) {
                    // the activity is already gone
                }
                startCover = null;
            }
        });
    }

    @Override
    protected void onDestroy() {
        appReady();
        super.onDestroy();
    }

    /** The app is already running and a file is opened with it (launchMode singleTask). */
    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        handleOpenWith(intent);
    }

    /** Called from Rust: the device name from the settings ("Galaxy A51"), else the model. */
    public String deviceName() {
        String name = null;
        try {
            name = Settings.Global.getString(getContentResolver(), "device_name");
        } catch (Throwable ignored) {
            // not available on this device
        }
        return name != null && !name.trim().isEmpty() ? name : Build.MODEL;
    }

    /** Called from Rust (any thread): lets the user choose where to save `data`. */
    public void saveFile(String name, byte[] data) {
        runOnUiThread(() -> {
            try {
                pendingSave = data;
                Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
                intent.addCategory(Intent.CATEGORY_OPENABLE);
                intent.setType("application/octet-stream");
                intent.putExtra(Intent.EXTRA_TITLE, name);
                startActivityForResult(intent, SAVE_FILE);
            } catch (Throwable t) {
                pendingSave = null;
                nativeFileSaved(String.valueOf(t));
            }
        });
    }

    /**
     * Called from Rust (any thread): a Google access token for the Drive synchronisation.
     * Once the user agreed it comes without any UI; `interactive` lets the account picker and
     * the consent screen show when needed (signing in), otherwise that is an error.
     */
    public void authorizeDrive(boolean interactive) {
        runOnUiThread(() -> {
            try {
                AuthorizationRequest request = AuthorizationRequest.builder()
                        .setRequestedScopes(Collections.singletonList(new Scope(DRIVE_APPDATA)))
                        .build();
                Identity.getAuthorizationClient(this).authorize(request)
                        .addOnSuccessListener(result -> {
                            if (!result.hasResolution()) {
                                nativeAuthorized(result.getAccessToken(), null);
                            } else if (!interactive) {
                                nativeAuthorized(null, "consent");
                            } else {
                                try {
                                    startIntentSenderForResult(
                                            result.getPendingIntent().getIntentSender(), AUTHORIZE, null, 0, 0, 0);
                                } catch (Throwable t) {
                                    nativeAuthorized(null, String.valueOf(t));
                                }
                            }
                        })
                        .addOnFailureListener(e -> nativeAuthorized(null, String.valueOf(e)));
            } catch (Throwable t) {
                nativeAuthorized(null, String.valueOf(t));
            }
        });
    }

    /** Called from Rust (any thread): shows the system file picker. */
    public void pickFile(int purpose) {
        runOnUiThread(() -> {
            try {
                pickPurpose = purpose;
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
            deliver(pickPurpose, result.getData());
        }
        if (requestCode == AUTHORIZE) {
            try {
                if (resultCode != RESULT_OK || result == null) {
                    nativeAuthorized(null, "cancelled");
                } else {
                    AuthorizationResult r = Identity.getAuthorizationClient(this).getAuthorizationResultFromIntent(result);
                    nativeAuthorized(r.getAccessToken(), null);
                }
            } catch (Throwable t) {
                nativeAuthorized(null, String.valueOf(t));
            }
        }
        if (requestCode == SAVE_FILE) {
            byte[] data = pendingSave;
            pendingSave = null;
            if (resultCode == RESULT_OK && result != null && result.getData() != null && data != null) {
                write(result.getData(), data);
            }
        }
    }

    private void write(Uri uri, byte[] data) {
        try (OutputStream out = getContentResolver().openOutputStream(uri, "wt")) {
            if (out == null) {
                throw new Exception("cannot open the file");
            }
            out.write(data);
            nativeFileSaved(null);
        } catch (Throwable t) {
            nativeFileSaved(String.valueOf(t));
        }
    }

    private void handleOpenWith(Intent intent) {
        if (intent != null && Intent.ACTION_VIEW.equals(intent.getAction()) && intent.getData() != null) {
            deliver(0, intent.getData());
        }
    }

    private void deliver(int purpose, Uri uri) {
        try {
            nativeFileReceived(purpose, read(uri), displayName(uri));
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
