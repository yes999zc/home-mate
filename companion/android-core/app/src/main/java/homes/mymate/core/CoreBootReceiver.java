package homes.mymate.core;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.os.Build;

/** Auto-starts the standalone Home Mate Core host service on device boot when enabled. */
public final class CoreBootReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        if (context == null || intent == null) {
            return;
        }
        String action = intent.getAction();
        boolean isPackageReplaced = Intent.ACTION_MY_PACKAGE_REPLACED.equals(action);
        if (!isPackageReplaced
                && !Intent.ACTION_BOOT_COMPLETED.equals(action)
                && !"android.intent.action.QUICKBOOT_POWERON".equals(action)) {
            return;
        }
        CoreConfig cfg = new CoreConfig(context);
        if (!isPackageReplaced && !cfg.isAutoStartOnBoot()) {
            return;
        }
        Intent svc = new Intent(context, CoreHostService.class);
        svc.setAction(CoreHostService.ACTION_START);
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                context.startForegroundService(svc);
            } else {
                context.startService(svc);
            }
        } catch (Throwable ignored) {
        }
    }
}
