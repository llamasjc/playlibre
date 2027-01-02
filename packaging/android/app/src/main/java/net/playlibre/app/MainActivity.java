package net.playlibre.app;

import android.Manifest;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Process;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.view.DisplayCutout;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowManager;

import java.io.File;

import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsCompat;
import androidx.core.view.WindowInsetsControllerCompat;

import com.google.androidgamesdk.GameActivity;
import com.google.firebase.FirebaseApp;
import com.google.firebase.messaging.FirebaseMessaging;

/**
 * PlayLibre's window: the game fills the whole screen, under the notch too,
 * and the status and navigation bars stay hidden as in other games. A swipe
 * in from the edge shows them for a moment.
 */
public class MainActivity extends GameActivity {
    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        WindowCompat.setDecorFitsSystemWindows(getWindow(), false);
        fillCutout();
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        View decor = getWindow().getDecorView();
        View view = findViewById(android.R.id.content);
        while (view != null && view != decor) {
            view.setFitsSystemWindows(false);
            view.setPadding(0, 0, 0, 0);
            view = view.getParent() instanceof View ? (View) view.getParent() : null;
        }
        hideSystemBars();
        startPush();
    }

    /**
     * Android is taking the window away for good. GameActivity's own
     * onDestroy waits for the native side to end, but that only ends when
     * the player quits from PlayLibre's menu, so both would wait for each
     * other and the app would freeze. Ending the process frees everything,
     * and the next start gets a fresh one.
     */
    @Override
    protected void onDestroy() {
        Process.killProcess(Process.myPid());
        super.onDestroy();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            fillCutout();
            hideSystemBars();
        }
    }

    /**
     * Runs the vibration motor at {@code strength}, from 0 (off) to 1, until
     * it is set again, for HapticService:SetMotor in games. Called from
     * PlayLibre's native code.
     */
    public void setMotor(float strength) {
        Vibrator vibrator = (Vibrator) getSystemService(Context.VIBRATOR_SERVICE);
        if (vibrator == null || !vibrator.hasVibrator()) {
            return;
        }
        if (strength <= 0f) {
            vibrator.cancel();
            return;
        }
        int amplitude = VibrationEffect.DEFAULT_AMPLITUDE;
        if (vibrator.hasAmplitudeControl()) {
            amplitude = Math.max(1, Math.min(255, Math.round(strength * 255f)));
        }
        // A motor runs until it is set back to 0; ten seconds at most, so a
        // game that forgets doesn't buzz on and on.
        vibrator.vibrate(VibrationEffect.createOneShot(10_000L, amplitude));
    }

    /**
     * How far in from each edge (left, top, right, bottom, in pixels) the
     * screen is clear of a notch or camera cut-out, so PlayLibre keeps its
     * menus and buttons out from under it. Called from native code.
     */
    public int[] getSafeInsets() {
        int[] insets = new int[4];
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            WindowInsets window = getWindow().getDecorView().getRootWindowInsets();
            DisplayCutout cutout = window == null ? null : window.getDisplayCutout();
            if (cutout != null) {
                insets[0] = cutout.getSafeInsetLeft();
                insets[1] = cutout.getSafeInsetTop();
                insets[2] = cutout.getSafeInsetRight();
                insets[3] = cutout.getSafeInsetBottom();
            }
        }
        return insets;
    }

    public String getTestPlace() {
        Intent intent = getIntent();
        if (intent == null || !"com.google.intent.action.TEST_LOOP".equals(intent.getAction())) {
            return null;
        }
        File place = new File(getExternalFilesDir(null), "test.rbxl");
        return place.isFile() ? place.getPath() : null;
    }

    private void startPush() {
        if (FirebaseApp.getApps(this).isEmpty()) {
            return;
        }
        if (Build.VERSION.SDK_INT >= 33
                && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, 1);
        }
        FirebaseMessaging.getInstance().getToken().addOnSuccessListener(token -> PushService.keep(this, token));
    }

    private void fillCutout() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) {
            return;
        }
        int mode = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R
                ? WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                : WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
        WindowManager.LayoutParams attributes = getWindow().getAttributes();
        if (attributes.layoutInDisplayCutoutMode != mode) {
            attributes.layoutInDisplayCutoutMode = mode;
            getWindow().setAttributes(attributes);
        }
    }

    private void hideSystemBars() {
        WindowInsetsControllerCompat controller =
                WindowCompat.getInsetsController(getWindow(), getWindow().getDecorView());
        controller.setSystemBarsBehavior(
                WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
        controller.hide(WindowInsetsCompat.Type.systemBars());
    }
}
