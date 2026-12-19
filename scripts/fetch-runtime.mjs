import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

// Рантайм (mpv/ffmpeg/poppler) нужен только Windows-сборке.
if (process.platform !== "win32") {
  process.exit(0);
}

const script = fileURLToPath(new URL("./fetch-windows-runtime.ps1", import.meta.url));
const result = spawnSync(
  "powershell",
  ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script],
  { stdio: "inherit" },
);
process.exit(result.status ?? 1);
