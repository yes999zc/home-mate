package homes.mymate.core;

import android.content.Context;
import android.content.SharedPreferences;
import android.content.res.AssetManager;
import android.os.Build;

import java.io.BufferedReader;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.util.LinkedHashMap;
import java.util.Locale;
import java.util.Map;

/**
 * Adaptive device configuration store for the Home Mate Standalone Android Core companion app.
 *
 * Automatically detects specialized headless speaker hardware (e.g. Phicomm R1) vs generic
 * Android devices (phones, tablets, 86 wall panels) while keeping loopback gateway binding as
 * the secure everyday default.
 */
public final class CoreConfig {

    private static final String PREFS_NAME = "home_mate_core_companion";
    private static final String KEY_AUTO_START = "auto_start_boot";
    private static final String KEY_ALLOW_LAN_GATEWAY = "allow_lan_gateway";
    private static final String KEY_WEB_PORT = "web_port";
    private static final String KEY_GATEWAY_PORT = "gateway_port";
    private static final String KEY_NODE_ID = "node_id";

    public static final int DEFAULT_WEB_PORT = 8930;
    public static final int DEFAULT_GATEWAY_PORT = 8932;

    private final SharedPreferences prefs;

    public CoreConfig(Context context) {
        this.prefs = context.getApplicationContext().getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE);
    }

    public boolean isAutoStartOnBoot() {
        return prefs.getBoolean(KEY_AUTO_START, true);
    }

    public void setAutoStartOnBoot(boolean enabled) {
        prefs.edit().putBoolean(KEY_AUTO_START, enabled).apply();
    }

    public boolean isAllowLanGateway() {
        return prefs.getBoolean(KEY_ALLOW_LAN_GATEWAY, false);
    }

    public void setAllowLanGateway(boolean enabled) {
        prefs.edit().putBoolean(KEY_ALLOW_LAN_GATEWAY, enabled).apply();
    }

    public int getWebPort() {
        int p = prefs.getInt(KEY_WEB_PORT, DEFAULT_WEB_PORT);
        return (p >= 1024 && p <= 65535) ? p : DEFAULT_WEB_PORT;
    }

    public int getGatewayPort() {
        int p = prefs.getInt(KEY_GATEWAY_PORT, DEFAULT_GATEWAY_PORT);
        return (p >= 1024 && p <= 65535) ? p : DEFAULT_GATEWAY_PORT;
    }

    public String getNodeId() {
        String saved = prefs.getString(KEY_NODE_ID, "");
        if (saved != null && !saved.trim().isEmpty()) {
            return saved.trim();
        }
        String fallback = buildDefaultNodeId(Build.MODEL, isPhicommR1Hardware());
        prefs.edit().putString(KEY_NODE_ID, fallback).apply();
        return fallback;
    }

    public String getDetectedProfileName() {
        return isPhicommR1Hardware() ? "phicomm-r1" : "generic-android";
    }

    public static boolean isPhicommR1Hardware() {
        try {
            Class<?> sm = Class.forName("android.os.ServiceManager");
            Object binder = sm.getMethod("getService", String.class).invoke(null, "msgcenter");
            if (binder != null) {
                return true;
            }
        } catch (Throwable ignored) {
        }
        String model = Build.MODEL != null ? Build.MODEL.toLowerCase(Locale.US) : "";
        return model.contains("rk322x");
    }

    public static String buildDefaultNodeId(String model, boolean r1) {
        if (r1) {
            return "r1-core";
        }
        String raw = model != null ? model.toLowerCase(Locale.US) : "android";
        StringBuilder sb = new StringBuilder("android-");
        for (int i = 0; i < raw.length() && sb.length() < 32; i++) {
            char c = raw.charAt(i);
            if ((c >= 'a' && c <= 'z') || (c >= '0' && c <= '9')) {
                sb.append(c);
            } else if (c == '-' || c == '_' || c == ' ') {
                if (sb.charAt(sb.length() - 1) != '-') {
                    sb.append('-');
                }
            }
        }
        String out = sb.toString();
        while (out.endsWith("-")) {
            out = out.substring(0, out.length() - 1);
        }
        return out.isEmpty() ? "android-core" : out;
    }

    /**
     * Parse KEY=VALUE lines from a bundled adaptive device profile ({@code assets/profiles/*.env}).
     * Ignores blank lines and {@code #} comments, and strips optional matching double quotes.
     */
    public static Map<String, String> parseProfileEnv(String content) {
        Map<String, String> out = new LinkedHashMap<String, String>();
        if (content == null || content.isEmpty()) {
            return out;
        }
        String[] lines = content.split("\\r?\\n");
        for (String rawLine : lines) {
            String line = rawLine.trim();
            if (line.isEmpty() || line.startsWith("#")) {
                continue;
            }
            int eq = line.indexOf('=');
            if (eq <= 0) {
                continue;
            }
            String key = line.substring(0, eq).trim();
            String val = line.substring(eq + 1).trim();
            if (val.length() >= 2 && val.startsWith("\"") && val.endsWith("\"")) {
                val = val.substring(1, val.length() - 1);
            }
            if (!key.isEmpty()) {
                out.put(key, val);
            }
        }
        return out;
    }

    /**
     * Load {@code assets/profiles/<profileName>.env} bundled inside the companion APK.
     */
    public static Map<String, String> loadBundledProfileEnv(Context context, String profileName) {
        if (context == null || profileName == null || profileName.trim().isEmpty()) {
            return new LinkedHashMap<String, String>();
        }
        String assetPath = "profiles/" + profileName.trim() + ".env";
        try {
            AssetManager am = context.getAssets();
            StringBuilder sb = new StringBuilder();
            try (InputStream is = am.open(assetPath);
                 BufferedReader br = new BufferedReader(new InputStreamReader(is, StandardCharsets.UTF_8))) {
                String line;
                while ((line = br.readLine()) != null) {
                    sb.append(line).append('\n');
                }
            }
            return parseProfileEnv(sb.toString());
        } catch (Throwable ignored) {
            return new LinkedHashMap<String, String>();
        }
    }
}
