package net.playlibre.app;

import android.content.Context;

import java.io.File;
import java.io.FileOutputStream;
import java.nio.charset.StandardCharsets;

import com.google.firebase.messaging.FirebaseMessagingService;

public class PushService extends FirebaseMessagingService {
    @Override
    public void onNewToken(String token) {
        keep(this, token);
    }

    static void keep(Context context, String token) {
        File file = new File(context.getFilesDir(), "push-token");
        File temp = new File(context.getFilesDir(), "push-token.new");
        try (FileOutputStream out = new FileOutputStream(temp)) {
            out.write(token.getBytes(StandardCharsets.UTF_8));
        } catch (Exception e) {
            return;
        }
        temp.renameTo(file);
    }
}
