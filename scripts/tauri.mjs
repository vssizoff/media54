import { spawnSync } from "node:child_process";

// Обёртка для Tauri CLI.
//
// linuxdeploy-plugin-gtk ищет GTK через LD_GTK_LIBRARY_PATH и на Arch/CachyOS
// может выбрать /usr/lib/<triplet>, если такой каталог существует (например,
// его создаёт сторонний драйвер принтера). Тогда gtk-плагин копирует
// immodules не туда и сборка AppImage падает. Передаём фактический libdir
// GTK из pkg-config, чтобы путь всегда совпадал с расположением GTK.
const env = { ...process.env };
if (process.platform === "linux" && !env.LD_GTK_LIBRARY_PATH) {
  const pkgconfig = spawnSync(
    "pkg-config",
    ["--variable=libdir", "gtk+-3.0"],
    { encoding: "utf8" },
  );
  const libdir = pkgconfig.status === 0 ? pkgconfig.stdout.trim() : "";
  if (libdir) {
    env.LD_GTK_LIBRARY_PATH = libdir;
  }
}

const result = spawnSync(
  process.execPath,
  ["run", "--bun", "tauri-cli", ...process.argv.slice(2)],
  { stdio: "inherit", env },
);
process.exit(result.status ?? 1);
