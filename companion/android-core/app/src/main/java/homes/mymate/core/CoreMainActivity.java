package homes.mymate.core;

import android.app.Activity;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.graphics.Color;
import android.os.Build;
import android.os.Bundle;
import android.os.IBinder;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.CompoundButton;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.NetworkInterface;
import java.util.Enumeration;
import java.util.List;
import java.util.Locale;

/**
 * Minimalist bilingual launcher & status dashboard for Home Mate Standalone Core Companion.
 * Works cleanly on headless smart speakers (Phicomm R1), 86 wall panels, tablets, and phones.
 */
public final class CoreMainActivity extends Activity implements CoreHostService.StatusListener {

    private CoreHostService hostService;
    private boolean bound = false;

    private TextView tvStatus;
    private TextView tvEndpoints;
    private TextView tvLogs;
    private CheckBox cbLanGateway;
    private CheckBox cbAutoStart;

    private final ServiceConnection conn = new ServiceConnection() {
        @Override
        public void onServiceConnected(ComponentName name, IBinder service) {
            hostService = ((CoreHostService.LocalBinder) service).getService();
            bound = true;
            hostService.setStatusListener(CoreMainActivity.this);
            refreshUi();
        }

        @Override
        public void onServiceDisconnected(ComponentName name) {
            if (hostService != null) {
                hostService.setStatusListener(null);
            }
            hostService = null;
            bound = false;
        }
    };

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        boolean zh = isChineseLocale();

        ScrollView scroll = new ScrollView(this);
        scroll.setBackgroundColor(Color.parseColor("#0F131A"));

        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        int pad = dp(18);
        root.setPadding(pad, pad, pad, pad);

        TextView title = new TextView(this);
        title.setText(zh ? "Home Mate 独立核心伴侣 (Core)" : "Home Mate Standalone Core");
        title.setTextColor(Color.WHITE);
        title.setTextSize(20);
        root.addView(title);

        tvStatus = new TextView(this);
        tvStatus.setTextColor(Color.parseColor("#8BE9FD"));
        tvStatus.setTextSize(14);
        tvStatus.setPadding(0, dp(8), 0, dp(6));
        root.addView(tvStatus);

        tvEndpoints = new TextView(this);
        tvEndpoints.setTextColor(Color.parseColor("#C9D1D9"));
        tvEndpoints.setTextSize(13);
        tvEndpoints.setPadding(0, 0, 0, dp(12));
        root.addView(tvEndpoints);

        LinearLayout btnRow = new LinearLayout(this);
        btnRow.setOrientation(LinearLayout.HORIZONTAL);
        Button btnRestart = new Button(this);
        btnRestart.setText(zh ? "启动 / 重启核心" : "Start / Restart");
        btnRestart.setOnClickListener(new View.OnClickListener() {
            @Override
            public void onClick(View v) {
                final CoreHostService svc = hostService;
                if (svc != null) {
                    svc.restartCoreProcessAsync();
                }
            }
        });
        btnRow.addView(btnRestart);

        Button btnStop = new Button(this);
        btnStop.setText(zh ? "停止" : "Stop");
        btnStop.setOnClickListener(new View.OnClickListener() {
            @Override
            public void onClick(View v) {
                final CoreHostService svc = hostService;
                if (svc != null) {
                    svc.stopCoreProcessAsync(false);
                }
            }
        });
        btnRow.addView(btnStop);
        root.addView(btnRow);

        CoreConfig cfg = new CoreConfig(this);
        cbLanGateway = new CheckBox(this);
        cbLanGateway.setText(zh ? "允许局域网其他网关接入 (:8932)" : "Allow LAN gateways (:8932)");
        cbLanGateway.setTextColor(Color.WHITE);
        cbLanGateway.setChecked(cfg.isAllowLanGateway());
        cbLanGateway.setOnCheckedChangeListener(new CompoundButton.OnCheckedChangeListener() {
            @Override
            public void onCheckedChanged(CompoundButton buttonView, boolean isChecked) {
                CoreConfig c = new CoreConfig(CoreMainActivity.this);
                c.setAllowLanGateway(isChecked);
                refreshUi();
                final CoreHostService svc = hostService;
                if (svc != null) {
                    svc.restartCoreProcessAsync();
                }
            }
        });
        root.addView(cbLanGateway);

        cbAutoStart = new CheckBox(this);
        cbAutoStart.setText(zh ? "开机自动启动核心服务" : "Auto-start Core on boot");
        cbAutoStart.setTextColor(Color.WHITE);
        cbAutoStart.setChecked(cfg.isAutoStartOnBoot());
        cbAutoStart.setOnCheckedChangeListener(new CompoundButton.OnCheckedChangeListener() {
            @Override
            public void onCheckedChanged(CompoundButton buttonView, boolean isChecked) {
                CoreConfig c = new CoreConfig(CoreMainActivity.this);
                c.setAutoStartOnBoot(isChecked);
            }
        });
        root.addView(cbAutoStart);

        tvLogs = new TextView(this);
        tvLogs.setTextColor(Color.parseColor("#9BA4B5"));
        tvLogs.setTextSize(11);
        tvLogs.setPadding(0, dp(12), 0, 0);
        root.addView(tvLogs, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));

        scroll.addView(root);
        setContentView(scroll);
        refreshUi();

        Intent svc = new Intent(this, CoreHostService.class);
        svc.setAction(CoreHostService.ACTION_START);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            startForegroundService(svc);
        } else {
            startService(svc);
        }
        bindService(svc, conn, Context.BIND_AUTO_CREATE);
    }

    @Override
    protected void onDestroy() {
        if (bound) {
            if (hostService != null) {
                hostService.setStatusListener(null);
            }
            unbindService(conn);
            bound = false;
        }
        super.onDestroy();
    }

    @Override
    public void onCoreStatusChanged() {
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                refreshUi();
            }
        });
    }

    public static String formatGatewayEndpoint(boolean allowLanGateway, String lanIp, int gatewayPort) {
        if (allowLanGateway) {
            String ip = (lanIp != null && !lanIp.trim().isEmpty()) ? lanIp.trim() : "127.0.0.1";
            return "Gateway (LAN): 0.0.0.0:" + gatewayPort + " (" + ip + ":" + gatewayPort + ")";
        }
        return "Local Gateway: 127.0.0.1:" + gatewayPort + " (loopback locked)";
    }

    private void refreshUi() {
        CoreConfig cfg = new CoreConfig(this);
        String ip = detectLanIpv4();
        String status = hostService != null ? hostService.getStatusText() : "Binding...";
        tvStatus.setText("Status: " + status + " | Profile: " + cfg.getDetectedProfileName());
        String gwEndpoint = formatGatewayEndpoint(cfg.isAllowLanGateway(), ip, cfg.getGatewayPort());
        tvEndpoints.setText(
                "Web Console: http://" + ip + ":" + cfg.getWebPort() + "/\n"
                + gwEndpoint);
        if (hostService != null) {
            List<String> lines = hostService.getRecentLogs();
            StringBuilder sb = new StringBuilder();
            int start = Math.max(0, lines.size() - 30);
            for (int i = start; i < lines.size(); i++) {
                sb.append(lines.get(i)).append('\n');
            }
            tvLogs.setText(sb.toString());
        }
    }

    private static boolean isChineseLocale() {
        Locale loc = Locale.getDefault();
        return loc != null && "zh".equalsIgnoreCase(loc.getLanguage());
    }

    private int dp(int v) {
        return Math.round(v * getResources().getDisplayMetrics().density);
    }

    private static String detectLanIpv4() {
        try {
            Enumeration<NetworkInterface> ifaces = NetworkInterface.getNetworkInterfaces();
            while (ifaces != null && ifaces.hasMoreElements()) {
                NetworkInterface nif = ifaces.nextElement();
                if (!nif.isUp() || nif.isLoopback()) {
                    continue;
                }
                Enumeration<InetAddress> addrs = nif.getInetAddresses();
                while (addrs != null && addrs.hasMoreElements()) {
                    InetAddress addr = addrs.nextElement();
                    if (addr instanceof Inet4Address && !addr.isLoopbackAddress()) {
                        return addr.getHostAddress();
                    }
                }
            }
        } catch (Throwable ignored) {
        }
        return "127.0.0.1";
    }
}
