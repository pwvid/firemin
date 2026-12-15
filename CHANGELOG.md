# Changelog

Semua perubahan penting proyek ini dicatat di file ini.
Format mengikuti [Keep a Changelog](https://keepachangelog.com/), dan versi
mengikuti [Semantic Versioning](https://semver.org/).

## [0.2.2] - 2026-12-15

Daftar browser di halaman Settings kini selalu mutakhir: browser yang baru
terdeteksi otomatis muncul tanpa perlu menyunting config secara manual.

### Added

- **Daftar *Browsers to watch* yang dinamis di Settings:** setiap halaman
  Settings dibuka, aplikasi memindai ulang browser yang terinstall/terdeteksi.
  Browser yang belum ada di config otomatis ditambahkan dalam keadaan
  tercentang, lengkap dengan hint baru. Perubahan daftar ini hanya disimpan
  ke `firemin.toml` saat **Save settings** diklik (**Cancel** tidak mengubah
  apa pun). Browser lama yang sudah ada di config tidak diduplikasi dan
  pengaturan per-browsernya tidak berubah.

### Changed

- Versi paket `0.2.2`; script installer disinkronkan.

## [0.2.1] - 2026-12-15

Polish halaman Settings berdasarkan masukan pengguna: informasi versi,
font yang lebih lembut, tombol Donate, dan pilihan download saat cek update.

### Added

- **Pilihan download sekarang atau nanti saat cek update manual:** bila
  pengecekan manual (menu tray **Check for updates** atau tombol di Settings)
  menemukan rilis baru, dialog menampilkan nama rilis serta versi saat ini →
  terbaru. **Yes** langsung mengunduh installer (progres di status tray) lalu
  menjalankannya; **No** menunda — menu **Install update** tetap aktif untuk
  dipasang kapan saja. Pengecekan otomatis saat startup tetap tanpa dialog.
- **Label versi** (`Version 0.2.1`) di header halaman Settings — diambil
  langsung dari versi paket, jadi selalu sinkron dengan rilis.
- Tombol **Donate** di footer halaman Settings, membuka
  https://saweria.co/latiefahmad di browser.
- **Font Segoe UI 9pt** di seluruh kontrol halaman Settings (sebelumnya
  memakai font raster bawaan kontrol Windows yang terlihat seperti era DOS).

### Changed

- Menu **Open config file** dipindah dari menu tray ke footer halaman
  Settings (di samping tombol Donate); menu tray tidak lagi memuat item
  tersebut.
- Versi paket `0.2.1`; script installer disinkronkan.

## [0.2.0] - 2026-12-15

Update adalah **rewrite Rust**-nya: halaman Settings visual + auto-update,
tetap ringan dan monochrome.

### Added

- **Halaman Settings visual** (menu tray **Settings…**, atau flag `--settings`):
  jendela native Windows (bukan webview/Electron) dengan warna sistem default
  (monochrome): grup *Trimming* (interval dalam detik + hint sederhana,
  threshold MB, daftar extended processes), grup *Browsers to watch*
  (checkbox per browser), grup *Startup and updates* (Start with Windows,
  Pause, cek update). Tombol **Save settings** menyimpan ke `firemin.toml`;
  **Cancel** tidak mengubah apa pun.
- **Auto-update dari GitHub Releases** (`pwvid/firemin`): tray mengecek versi
  terbaru beberapa detik setelah start (bisa dimatikan di Settings /
  `check_updates = false` di config) dan lewat menu **Check for updates**.
  Bila ada versi baru, menu **Install update** aktif — klik untuk mengunduh
  installer ke folder temp (progres tampil di status tray) lalu menjalankannya.
  Tidak ada instalasi diam-diam. Cek manual dari CLI: `--check-update`.
- Ikon tray disamakan dengan ikon shortcut desktop/Start menu (file
  `Firemin.ico` yang sama, di-embed ke binary dan didekode saat startup).

### Changed

- Versi paket `0.2.0`; script installer disinkronkan.

### Fixed

- Tombol **Cancel**/**Save settings** di halaman Settings tidak lagi
  terpotong di tepi bawah layar: ukuran window kini dikonversi dari client
  area ke ukuran window sebenarnya (`AdjustWindowRectEx`) dan window
  diposisikan di tengah area kerja layar.

## [0.1.0] - 2026-12-15

Rilis pertama **rewrite Rust** dari Firemin lama (AutoIt, 2018). Tujuan sama
seperti aslinya — menghemat RAM browser — tetapi sebagai aplikasi tray native
yang ringan (binary ±0.7 MiB, working set sendiri ±8 MiB), tanpa runtime AutoIt
dan tanpa framework berat (Electron/Tauri/WebView).

### Added

- **Core trimmer** (`rust/src/processes.rs`): snapshot seluruh proses via
  Toolhelp `CreateToolhelp32Snapshot`, baca working set & private bytes per
  proses (`GetProcessMemoryInfo`), dan trim via `EmptyWorkingSet`
  (`PROCESS_SET_QUOTA`), meniru perilaku `_WinAPI_EmptyWorkingSet` versi lama.
- **Auto-detect semua browser** (`rust/src/detect.rs`): Chrome, Edge, Firefox
  (termasuk Developer Edition & Nightly), Chromium, Brave, Opera, Vivaldi,
  Waterfox, LibreWolf, Zen — dideteksi dari lokasi install standar maupun dari
  proses yang sedang berjalan, jadi browser yang dibuka belakangan ikut terpantau.
- **Pengelompokan proses per profil**: seluruh proses turunan browser dihitung
  sebagai satu total (memperbaiki undercount versi lama), dengan pengecualian
  `crashpad_handler`, `googleupdate`, `msedgeupdate`, plus dukungan proses
  extended dari config (default `plugin-container.exe`).
- **CLI console** (`firemin-rs.exe`): `--list` (laporan RAM per browser + total),
  `--once`, `--dry-run`, `--duration`, `--browser`, `--interval`, `--threshold`,
  `--verbose`; loop foreground dengan Ctrl+C untuk berhenti.
- **Aplikasi tray** (`firemin-tray.exe`, GUI subsystem tanpa window console):
  ikon tray + menu (status RAM live, Pause, Trim now, Open config,
  **Start with Windows**, Quit), klik dua kali ikon = trim sekarang. Loop trim
  berjalan di worker thread terpisah dari message pump Windows.
- **Single-instance guard**: mutex `Local\FireminRs.Tray` mencegah dua instance
  tray berjalan bersamaan.
- **Autostart per-user**: entri `HKCU\...\CurrentVersion\Run` dikelola dari menu
  tray maupun CLI (`--autostart` / `--no-autostart`).
- **Konfigurasi TOML** (`config.rs`, tanpa dependensi eksternal): interval &
  threshold global, profil browser per item (dengan override threshold),
  daftar proses extended. Default masuk akal untuk browser modern:
  interval 1000 ms, threshold 256 MB.
- **Import config legacy**: `--import-legacy Firemin.ini` membaca config versi
  lama (BrowserPath, Boost, ReduceLimit, ExtendedProcs) dengan peringatan bila
  threshold warisan terlalu kecil untuk browser sekarang.
- **Penempatan config cerdas**: mode installed memakai
  `%APPDATA%\Firemin\firemin.toml`; bila `firemin.toml` ada di samping exe,
  mode portable dipakai otomatis.
- **Installer Inno Setup 6** (`rust/installer/`): per-user tanpa UAC ke
  `%LocalAppData%\Programs\Firemin`, ikon asli dari `Themes\Icons\Firemin.ico`,
  shortcut Start Menu/desktop, task autostart, matikan proses yang berjalan saat
  upgrade/uninstall, dan pertanyaan hapus settings saat uninstall — meniru
  bentuk installer Firemin original. Script build `build-installer.ps1`.
- **README** yang menjelaskan asal-usul proyek: rewrite Rust dari Firemin lama.

### Notes

- Belum ada auto-update dan halaman settings visual (config diedit via
  `firemin.toml`; menu tray menyediakan *Open config*).
- Installer/ exe belum ditandatangani digital — warning SmartScreen mungkin
  muncul pada instalasi pertama.
- Trim nyata teruji end-to-end pada proses contoh; terhadap Chrome yang sedang
  berjalan mode yang terverifikasi adalah `--dry-run`/`--list`.
- Build saat ini x64 (Windows 10+). Binary tray memakai `tray-icon` 0.21 /
  `windows-sys` 0.59–0.60 agar bisa dibangun dengan toolchain GNU tanpa dlltool.
