package homes.mymate.core;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.content.res.AssetManager;
import android.net.wifi.WifiManager;
import android.os.Binder;
import android.os.Build;
import android.os.IBinder;
import android.os.PowerManager;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import android.util.Log;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.RejectedExecutionException;

/**
 * Foreground supervisor service hosting the native {@code libhmcore.so} binary on Android.
 *
 * Runs completely unrooted on Android 5.1+ (API 21+) by executing the NDK-compiled Bionic
 * {@code libhmcore.so} directly from {@code applicationInfo.nativeLibraryDir}, providing native
 * Android DNS resolution, local SQLite storage inside {@code getFilesDir()/data}, bundled Web UI
 * extraction into {@code getFilesDir()/web}, and bounded exponential-backoff crash recovery.
 */
public final class CoreHostService extends Service {

    private static final String TAG = "HomeMateCoreHost";
    private static final String CHANNEL_ID = "home_mate_core_host";
    private static final int NOTIFICATION_ID = 4201;
    private static final int MAX_LOG_LINES = 120;

    public static final String ACTION_START = "homes.mymate.core.ACTION_START";
    public static final String ACTION_STOP = "homes.mymate.core.ACTION_STOP";
    public static final String ACTION_RESTART = "homes.mymate.core.ACTION_RESTART";

    public interface StatusListener {
        void onCoreStatusChanged();
    }

    public final class LocalBinder extends Binder {
        public CoreHostService getService() {
            return CoreHostService.this;
        }
    }

    private final IBinder binder = new LocalBinder();
    private final Object logLock = new Object();
    private final ArrayDeque<String> logRing = new ArrayDeque<String>(MAX_LOG_LINES);
    private final ExecutorService controlExecutor = Executors.newSingleThreadExecutor();

    private CoreConfig config;
    private PowerManager.WakeLock wakeLock;
    private WifiManager.WifiLock wifiLock;
    private final Object lifecycleLock = new Object();
    private long supervisorGeneration = 0L;
    private volatile boolean supervisorRunning = false;
    private volatile boolean explicitStopRequested = false;
    private volatile boolean childAlive = false;
    private volatile String statusText = "Stopped";
    private volatile Process childProcess = null;
    private volatile Thread supervisorThread = null;
    private volatile StatusListener listener = null;

    @Override
    public void onCreate() {
        super.onCreate();
        config = new CoreConfig(this);
        startForegroundInternal("Starting Home Mate Core...");
        acquireWakeLockIfNeeded();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        startForegroundInternal(childAlive ? "Running" : "Starting Home Mate Core...");
        String action = intent != null ? intent.getAction() : ACTION_START;
        if (ACTION_STOP.equals(action)) {
            explicitStopRequested = true;
            stopCoreProcessAsync(true);
            return START_NOT_STICKY;
        }
        explicitStopRequested = false;
        if (ACTION_RESTART.equals(action)) {
            restartCoreProcessAsync();
            return START_STICKY;
        }
        startCoreSupervisor();
        return START_STICKY;
    }

    @Override
    public void onTaskRemoved(Intent rootIntent) {
        super.onTaskRemoved(rootIntent);
        if (!explicitStopRequested) {
            appendLog("TASK: Activity task removed; keeping CoreHostService alive");
            Intent restart = new Intent(getApplicationContext(), CoreHostService.class);
            restart.setAction(ACTION_START);
            try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    getApplicationContext().startForegroundService(restart);
                } else {
                    getApplicationContext().startService(restart);
                }
            } catch (Throwable ignored) {
            }
        }
    }

    @Override
    public IBinder onBind(Intent intent) {
        startCoreSupervisor();
        return binder;
    }

    @Override
    public void onDestroy() {
        Process proc;
        synchronized (lifecycleLock) {
            supervisorGeneration++;
            supervisorRunning = false;
            childAlive = false;
            proc = childProcess;
        }
        if (proc != null) {
            try {
                proc.destroy();
            } catch (Throwable ignored) {
            }
        }
        try {
            controlExecutor.execute(new Runnable() {
                @Override
                public void run() {
                    stopCoreProcess();
                    releaseWakeLock();
                }
            });
        } catch (RejectedExecutionException ignored) {
            releaseWakeLock();
        }
        controlExecutor.shutdown();
        super.onDestroy();
    }

    public void setStatusListener(StatusListener listener) {
        this.listener = listener;
    }

    public CoreConfig getCoreConfig() {
        return config;
    }

    public boolean isCoreRunning() {
        return childAlive;
    }

    public String getStatusText() {
        return statusText;
    }

    public List<String> getRecentLogs() {
        synchronized (logLock) {
            return new ArrayList<String>(logRing);
        }
    }

    public synchronized void startCoreSupervisor() {
        final long myGen;
        synchronized (lifecycleLock) {
            if (supervisorRunning) {
                return;
            }
            supervisorGeneration++;
            myGen = supervisorGeneration;
            supervisorRunning = true;
            Thread t = new Thread(new Runnable() {
                @Override
                public void run() {
                    runSupervisorLoop(myGen);
                }
            }, "hm-core-supervisor-" + myGen);
            t.setDaemon(true);
            supervisorThread = t;
            t.start();
        }
    }

    public synchronized void stopCoreProcess() {
        Process proc;
        Thread t;
        synchronized (lifecycleLock) {
            supervisorGeneration++;
            supervisorRunning = false;
            childAlive = false;
            proc = childProcess;
            childProcess = null;
            t = supervisorThread;
            supervisorThread = null;
            statusText = "Stopped";
        }
        if (proc != null) {
            try {
                proc.destroy();
            } catch (Throwable ignored) {
            }
            // Bounded API-21-safe wait so TCP :8930/:8932 and SQLite WAL release cleanly before any restart
            waitForProcessExitBounded(proc, 2500L);
        }
        if (t != null && t != Thread.currentThread()) {
            t.interrupt();
            try {
                t.join(500L);
            } catch (InterruptedException ignored) {
                Thread.currentThread().interrupt();
            }
        }
        try {
            File pidFile = new File(new File(getFilesDir(), "data"), "hm-core.pid");
            if (pidFile.exists()) {
                pidFile.delete();
            }
        } catch (Throwable ignored) {
        }
        updateNotification("Stopped");
        notifyStatus();
    }

    private static void waitForProcessExitBounded(Process proc, long timeoutMs) {
        long timeoutNs = Math.max(100L, timeoutMs) * 1_000_000L;
        long startNs = System.nanoTime();
        while ((System.nanoTime() - startNs) < timeoutNs) {
            try {
                proc.exitValue();
                return;
            } catch (IllegalThreadStateException stillRunning) {
                try {
                    Thread.sleep(50L);
                } catch (InterruptedException ie) {
                    Thread.currentThread().interrupt();
                    return;
                }
            } catch (Throwable ignored) {
                return;
            }
        }
    }

    private void cleanupOrphanCoreProcess(File pidFile) {
        if (!pidFile.exists()) {
            return;
        }
        String raw = readSmallFile(pidFile);
        int pid;
        try {
            pid = Integer.parseInt(raw.trim());
        } catch (NumberFormatException ignored) {
            pidFile.delete();
            return;
        }
        int myPid = android.os.Process.myPid();
        int myUid = android.os.Process.myUid();
        if (pid <= 1 || pid == myPid || !isOurCoreProcessAlive(pid, myUid)) {
            pidFile.delete();
            return;
        }
        appendLog("ORPHAN: terminating stale libhmcore.so pid=" + pid);
        try {
            Os.kill(pid, OsConstants.SIGTERM);
        } catch (ErrnoException ignored) {
            pidFile.delete();
            return;
        } catch (Throwable ignored) {
        }
        long waitNs = 2_500_000_000L;
        long startNs = System.nanoTime();
        while ((System.nanoTime() - startNs) < waitNs && isOurCoreProcessAlive(pid, myUid)) {
            try {
                Thread.sleep(50L);
            } catch (InterruptedException ie) {
                Thread.currentThread().interrupt();
                return;
            }
        }
        if (isOurCoreProcessAlive(pid, myUid)) {
            appendLog("ORPHAN: escalating SIGKILL for pid=" + pid);
            try {
                Os.kill(pid, OsConstants.SIGKILL);
            } catch (Throwable ignored) {
                try {
                    android.os.Process.killProcess(pid);
                } catch (Throwable ignored2) {
                }
            }
            long killStartNs = System.nanoTime();
            while ((System.nanoTime() - killStartNs) < 500_000_000L && isOurCoreProcessAlive(pid, myUid)) {
                try {
                    Thread.sleep(25L);
                } catch (InterruptedException ie) {
                    Thread.currentThread().interrupt();
                    break;
                }
            }
        }
        pidFile.delete();
    }

    private static boolean isOurCoreProcessAlive(int pid, int expectedUid) {
        File procDir = new File("/proc/" + pid);
        if (!procDir.exists()) {
            return false;
        }
        String cmdline = readProcBytesAsString(new File(procDir, "cmdline"), 512);
        if (!cmdline.contains("libhmcore.so")) {
            return false;
        }
        Integer uid = readProcRealUid(new File(procDir, "status"));
        return uid != null && uid.intValue() == expectedUid;
    }

    private static String readProcBytesAsString(File f, int maxBytes) {
        try (FileInputStream fis = new FileInputStream(f)) {
            byte[] buf = new byte[maxBytes];
            int n = fis.read(buf);
            if (n <= 0) {
                return "";
            }
            for (int i = 0; i < n; i++) {
                if (buf[i] == 0) {
                    buf[i] = ' ';
                }
            }
            return new String(buf, 0, n, StandardCharsets.UTF_8);
        } catch (Throwable ignored) {
            return "";
        }
    }

    private static Integer readProcRealUid(File statusFile) {
        try (BufferedReader br = new BufferedReader(
                new InputStreamReader(new FileInputStream(statusFile), StandardCharsets.UTF_8))) {
            String line;
            while ((line = br.readLine()) != null) {
                if (line.startsWith("Uid:")) {
                    String[] parts = line.substring(4).trim().split("\\s+");
                    if (parts.length >= 1) {
                        return Integer.valueOf(parts[0]);
                    }
                    return null;
                }
            }
        } catch (Throwable ignored) {
        }
        return null;
    }

    private boolean isCurrentGeneration(long gen) {
        synchronized (lifecycleLock) {
            return supervisorRunning && supervisorGeneration == gen;
        }
    }

    public synchronized void restartCoreProcess() {
        stopCoreProcess();
        startCoreSupervisor();
    }

    /**
     * Offloads restart onto the service-owned single-threaded control executor so neither
     * UI callers nor {@link #onStartCommand} block the main thread and Activity teardown
     * never interrupts an in-flight bounded process stop/restart.
     */
    public void restartCoreProcessAsync() {
        try {
            controlExecutor.execute(new Runnable() {
                @Override
                public void run() {
                    restartCoreProcess();
                }
            });
        } catch (RejectedExecutionException ignored) {
        }
    }

    /**
     * Offloads process shutdown onto the service-owned control executor.
     */
    public void stopCoreProcessAsync(final boolean stopSelfAfter) {
        try {
            controlExecutor.execute(new Runnable() {
                @Override
                public void run() {
                    stopCoreProcess();
                    if (stopSelfAfter) {
                        stopSelf();
                    }
                }
            });
        } catch (RejectedExecutionException ignored) {
            if (stopSelfAfter) {
                stopSelf();
            }
        }
    }

    private void runSupervisorLoop(final long myGen) {
        File dataDir = new File(getFilesDir(), "data");
        File webDir = new File(getFilesDir(), "web");
        if (!dataDir.exists()) {
            dataDir.mkdirs();
        }
        extractBundledWebConsoleIfNeeded(webDir);

        File nativeDir = new File(getApplicationInfo().nativeLibraryDir);
        File coreBin = new File(nativeDir, "libhmcore.so");
        if (!coreBin.exists()) {
            synchronized (lifecycleLock) {
                if (supervisorGeneration == myGen) {
                    statusText = "Error: libhmcore.so missing in " + nativeDir.getAbsolutePath();
                    supervisorRunning = false;
                }
            }
            appendLog("ERR: " + statusText);
            notifyStatus();
            return;
        }

        long[] backoffMs = new long[]{1000L, 2000L, 5000L, 10000L, 20000L};
        int attempt = 0;
        File pidFile = new File(dataDir, "hm-core.pid");

        while (isCurrentGeneration(myGen) && !Thread.currentThread().isInterrupted()) {
            long startedNs = System.nanoTime();
            Process proc = null;
            try {
                cleanupOrphanCoreProcess(pidFile);
                int webPort = config.getWebPort();
                int gwPort = config.getGatewayPort();
                boolean allowLanGw = config.isAllowLanGateway();
                String profileName = config.getDetectedProfileName();
                String gwBind = (allowLanGw ? "0.0.0.0:" : "127.0.0.1:") + gwPort;
                String webBind = "0.0.0.0:" + webPort;

                ProcessBuilder pb = new ProcessBuilder(coreBin.getAbsolutePath());
                pb.directory(dataDir);
                pb.redirectErrorStream(true);
                Map<String, String> env = pb.environment();
                // Load bundled adaptive profile defaults (assets/profiles/<profile>.env) first,
                // then overlay explicit runtime paths and user-selected bind/security flags.
                Map<String, String> profileEnv = CoreConfig.loadBundledProfileEnv(this, profileName);
                for (Map.Entry<String, String> e : profileEnv.entrySet()) {
                    env.put(e.getKey(), e.getValue());
                }
                env.put("HM_DATA_DIR", dataDir.getAbsolutePath());
                env.put("HM_WEB_DIR", webDir.getAbsolutePath());
                env.put("HM_BIND", webBind);
                env.put("HM_GATEWAY_BIND", gwBind);
                env.put("HM_GATEWAY_ALLOW_LAN", allowLanGw ? "1" : "0");
                env.put("HM_GATEWAY_LOCK_LOOPBACK", allowLanGw ? "0" : "1");
                env.put("HM_PROFILE", profileName);
                env.put("HM_NODE_ID", config.getNodeId());
                env.put("HM_PARENT_DEATH_SIG", "1");
                env.put("HM_PID_FILE", pidFile.getAbsolutePath());
                if (!env.containsKey("RUST_LOG")) {
                    env.put("RUST_LOG", "info");
                }
                env.put("HOME", dataDir.getAbsolutePath());
                env.put("TMPDIR", getCacheDir().getAbsolutePath());

                appendLog("LAUNCH: " + coreBin.getAbsolutePath()
                        + " profile=" + profileName
                        + " profileKeys=" + profileEnv.size()
                        + " web=" + webBind
                        + " gw=" + gwBind
                        + " lockLoopback=" + (allowLanGw ? "0" : "1"));

                proc = pb.start();
                boolean accepted = false;
                String runningBanner = "Running (" + config.getDetectedProfileName() + " · :" + webPort + ")";
                synchronized (lifecycleLock) {
                    if (supervisorRunning && supervisorGeneration == myGen) {
                        childProcess = proc;
                        childAlive = true;
                        statusText = runningBanner;
                        accepted = true;
                    }
                }
                if (!accepted) {
                    try {
                        proc.destroy();
                    } catch (Throwable ignored) {
                    }
                    break;
                }
                updateNotification(runningBanner);
                notifyStatus();

                try (BufferedReader br = new BufferedReader(
                        new InputStreamReader(proc.getInputStream(), StandardCharsets.UTF_8))) {
                    String line;
                    while (isCurrentGeneration(myGen) && (line = br.readLine()) != null) {
                        appendLog(line);
                    }
                }
                int exitCode = proc.waitFor();
                appendLog("EXIT: hm-core exited with code=" + exitCode);
            } catch (Throwable t) {
                if (isCurrentGeneration(myGen)) {
                    appendLog("ERR: launch/supervise failed: " + t.getMessage());
                }
            } finally {
                if (isCurrentGeneration(myGen) && pidFile.exists()) {
                    pidFile.delete();
                }
                boolean notify = false;
                synchronized (lifecycleLock) {
                    if (supervisorGeneration == myGen) {
                        if (childProcess == proc) {
                            childProcess = null;
                        }
                        childAlive = false;
                        statusText = supervisorRunning ? "Restarting..." : "Stopped";
                        notify = true;
                    }
                }
                if (notify) {
                    notifyStatus();
                }
            }

            if (!isCurrentGeneration(myGen)) {
                break;
            }
            if ((System.nanoTime() - startedNs) > 60_000_000_000L) {
                attempt = 0;
            }
            long delay = backoffMs[Math.min(attempt, backoffMs.length - 1)];
            attempt++;
            try {
                Thread.sleep(delay);
            } catch (InterruptedException ignored) {
                break;
            }
        }
    }

    private void extractBundledWebConsoleIfNeeded(File webDir) {
        try {
            AssetManager am = getAssets();
            String[] top = am.list("web");
            if (top == null || top.length == 0) {
                return;
            }
            android.content.pm.PackageInfo pkgInfo =
                    getPackageManager().getPackageInfo(getPackageName(), 0);
            String stamp = pkgInfo.versionName
                    + "-" + pkgInfo.versionCode
                    + "-" + pkgInfo.lastUpdateTime;
            File stampFile = new File(webDir, ".hm_web_stamp");
            if (stampFile.exists() && stamp.equals(readSmallFile(stampFile))) {
                return;
            }
            if (!webDir.exists()) {
                webDir.mkdirs();
            } else {
                // Remove stale hashed bundles before extracting updated console assets.
                deleteTreeQuietly(new File(webDir, "assets"));
            }
            copyAssetTree(am, "web", webDir);
            try (FileOutputStream fos = new FileOutputStream(stampFile)) {
                fos.write(stamp.getBytes(StandardCharsets.UTF_8));
            }
            appendLog("WEB: Extracted bundled console assets (" + stamp + ")");
        } catch (Throwable t) {
            appendLog("WARN: Web console asset extract skipped: " + t.getMessage());
        }
    }

    private static void deleteTreeQuietly(File target) {
        if (target == null || !target.exists()) {
            return;
        }
        File[] children = target.listFiles();
        if (children != null) {
            for (File child : children) {
                deleteTreeQuietly(child);
            }
        }
        try {
            target.delete();
        } catch (Throwable ignored) {
        }
    }

    private static void copyAssetTree(AssetManager am, String assetPath, File targetDir) throws IOException {
        String[] children = am.list(assetPath);
        if (children == null || children.length == 0) {
            File parent = targetDir.getParentFile();
            if (parent != null && !parent.exists()) {
                parent.mkdirs();
            }
            try (InputStream is = am.open(assetPath);
                 FileOutputStream fos = new FileOutputStream(targetDir)) {
                byte[] buf = new byte[8192];
                int n;
                while ((n = is.read(buf)) > 0) {
                    fos.write(buf, 0, n);
                }
            }
            return;
        }
        if (!targetDir.exists()) {
            targetDir.mkdirs();
        }
        for (String child : children) {
            if (child.startsWith("._")) {
                continue;
            }
            copyAssetTree(am, assetPath + "/" + child, new File(targetDir, child));
        }
    }

    private static String readSmallFile(File f) {
        try (InputStream is = new java.io.FileInputStream(f)) {
            byte[] buf = new byte[(int) Math.min(256L, f.length())];
            int n = is.read(buf);
            return n > 0 ? new String(buf, 0, n, StandardCharsets.UTF_8).trim() : "";
        } catch (IOException ignored) {
            return "";
        }
    }

    private void appendLog(String line) {
        if (line == null) {
            return;
        }
        Log.i(TAG, line);
        synchronized (logLock) {
            if (logRing.size() >= MAX_LOG_LINES) {
                logRing.removeFirst();
            }
            logRing.addLast(line);
        }
        notifyStatus();
    }

    private void notifyStatus() {
        StatusListener l = this.listener;
        if (l != null) {
            l.onCoreStatusChanged();
        }
    }

    @SuppressWarnings("deprecation")
    private void acquireWakeLockIfNeeded() {
        try {
            PowerManager pm = (PowerManager) getSystemService(Context.POWER_SERVICE);
            if (pm != null && wakeLock == null) {
                wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "HomeMateCore::HostLock");
                wakeLock.setReferenceCounted(false);
                wakeLock.acquire();
            }
        } catch (Throwable ignored) {
        }
        try {
            Context appCtx = getApplicationContext();
            WifiManager wm = appCtx != null
                    ? (WifiManager) appCtx.getSystemService(Context.WIFI_SERVICE)
                    : null;
            if (wm != null && wifiLock == null) {
                wifiLock = wm.createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "HomeMateCore::WifiLock");
                wifiLock.setReferenceCounted(false);
                wifiLock.acquire();
            }
        } catch (Throwable ignored) {
        }
    }

    private void releaseWakeLock() {
        if (wakeLock != null) {
            try {
                if (wakeLock.isHeld()) {
                    wakeLock.release();
                }
            } catch (Throwable ignored) {
            }
            wakeLock = null;
        }
        if (wifiLock != null) {
            try {
                if (wifiLock.isHeld()) {
                    wifiLock.release();
                }
            } catch (Throwable ignored) {
            }
            wifiLock = null;
        }
    }

    @SuppressWarnings("deprecation")
    private Notification buildNotification(String text) {
        NotificationManager nm = (NotificationManager) getSystemService(Context.NOTIFICATION_SERVICE);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && nm != null) {
            NotificationChannel ch = new NotificationChannel(
                    CHANNEL_ID, "Home Mate Standalone Core", NotificationManager.IMPORTANCE_LOW);
            nm.createNotificationChannel(ch);
        }
        Intent launch = new Intent(this, CoreMainActivity.class);
        int piFlags = Build.VERSION.SDK_INT >= Build.VERSION_CODES.M
                ? (PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE)
                : PendingIntent.FLAG_UPDATE_CURRENT;
        PendingIntent pi = PendingIntent.getActivity(this, 0, launch, piFlags);

        Notification.Builder b = (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O)
                ? new Notification.Builder(this, CHANNEL_ID)
                : new Notification.Builder(this);
        b.setContentTitle("Home Mate Core")
                .setContentText(text)
                .setSmallIcon(android.R.drawable.stat_notify_sync)
                .setContentIntent(pi)
                .setOngoing(true);
        return b.build();
    }

    private void startForegroundInternal(String text) {
        Notification n = buildNotification(text);
        try {
            if (Build.VERSION.SDK_INT >= 29) {
                startForeground(NOTIFICATION_ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC);
            } else {
                startForeground(NOTIFICATION_ID, n);
            }
        } catch (Throwable t) {
            startForeground(NOTIFICATION_ID, n);
        }
    }

    private void updateNotification(String text) {
        try {
            NotificationManager nm = (NotificationManager) getSystemService(Context.NOTIFICATION_SERVICE);
            if (nm != null) {
                nm.notify(NOTIFICATION_ID, buildNotification(text));
            }
        } catch (Throwable ignored) {
        }
    }
}
