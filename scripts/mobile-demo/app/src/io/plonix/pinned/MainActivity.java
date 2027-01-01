package io.plonix.pinned;

import android.app.Activity;
import android.graphics.Color;
import android.os.Bundle;
import android.util.Log;
import android.view.Gravity;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.net.HttpURLConnection;
import java.net.URL;

/** A test app that pins its server's certificates in its network security config. */
public class MainActivity extends Activity {
    static final String URL_TO_CALL = "https://api.github.com/zen";
    TextView status, detail;

    @Override
    protected void onCreate(Bundle b) {
        super.onCreate(b);
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setGravity(Gravity.CENTER_HORIZONTAL);
        box.setPadding(48, 160, 48, 48);
        TextView title = new TextView(this);
        title.setText("Pinned test app");
        title.setTextSize(26);
        title.setTextColor(Color.BLACK);
        TextView what = new TextView(this);
        what.setText("Calls " + URL_TO_CALL + " with certificate pinning");
        what.setTextSize(15);
        what.setPadding(0, 16, 0, 64);
        status = new TextView(this);
        status.setTextSize(30);
        detail = new TextView(this);
        detail.setTextSize(15);
        detail.setPadding(0, 32, 0, 0);
        box.addView(title);
        box.addView(what);
        box.addView(status);
        box.addView(detail);
        setContentView(box);
        new Thread(this::loop).start();
    }

    void loop() {
        while (!isFinishing()) {
            String s, d;
            int colour;
            try {
                HttpURLConnection c = (HttpURLConnection) new URL(URL_TO_CALL).openConnection();
                c.setRequestProperty("User-Agent", "PinnedTestApp/1.0");
                c.setConnectTimeout(8000);
                c.setReadTimeout(8000);
                int code = c.getResponseCode();
                BufferedReader r = new BufferedReader(new InputStreamReader(c.getInputStream()));
                String body = r.readLine();
                r.close();
                s = "✓ Connected";
                d = "HTTP " + code + "\n\n" + body;
                colour = Color.rgb(0, 130, 60);
            } catch (Exception e) {
                s = "✗ Blocked by pinning";
                d = e.getClass().getSimpleName() + ": " + e.getMessage();
                colour = Color.rgb(200, 30, 30);
            }
            Log.i("PinnedTestApp", s + " " + d);
            final String fs = s, fd = d;
            final int fc = colour;
            runOnUiThread(() -> {
                status.setText(fs);
                status.setTextColor(fc);
                detail.setText(fd);
            });
            try { Thread.sleep(3000); } catch (InterruptedException e) { return; }
        }
    }
}
