# waydroid-slim

A minimal Rust CLI and GitHub Actions workflow that takes Waydroid's official `VANILLA` `system.img` and `MAINLINE` `vendor.img` (`x86_64`), strips non-essential AOSP/LineageOS apps, wallpapers, ringtones, TTS, and rarely used script fonts, and repacks smaller ext4 images tailored for running **WhatsApp** (with no Google bloat).

## Build in the Cloud (GitHub Actions)

1. Upload the contents of this archive to a GitHub repository.
2. Open the **Actions** tab → **Build Slim Waydroid Images** → **Run workflow**.
3. Download the `waydroid-whatsapp-minimal-x86_64` artifact containing `system.img`, `vendor.img`, and `slim-report.json`.

## Install on Waydroid (Zorin OS / Linux)

```bash
sudo waydroid container stop
sudo mkdir -p /var/lib/waydroid/images
sudo cp system.img vendor.img /var/lib/waydroid/images/
sudo waydroid init -f
sudo systemctl start waydroid-container
waydroid app install WhatsApp.apk
```

## Notes

- **Push notifications:** `VANILLA` images exclude Google Play Services / FCM. WhatsApp runs fine while open or via periodic background wakeups, or you can install microG if you want instant push delivery.
- **Customizing:** Edit `profiles/whatsapp_minimal.json` to add or remove packages before running the workflow. Everything in `protected_system_patterns` (SystemUI, SettingsProvider, WebView, ContactsProvider, MediaProvider, DownloadProvider, PermissionController, LatinIME, etc.) is kept safe.
- **Dry run:** Pass `--dry-run` to inspect every removed entry and byte count before repacking.
