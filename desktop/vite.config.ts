import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import pkg from "./package.json" with { type: "json" };

// Tauri 前端构建配置：固定端口供 devUrl 引用
export default defineConfig({
  // 应用版本单一事实来源：package.json（D-7），构建期注入 __APP_VERSION__
  define: {
    __APP_VERSION__: JSON.stringify(pkg.version),
  },
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
    // 不监听 Rust 侧：cargo 重编译时 target 下的 exe 被占用，FSWatcher 报
    // EBUSY 未处理错误会把 beforeDevCommand 整个带崩（Windows 实测）。
    // Rust 改动由 tauri dev 自行触发重编译，与前端 watch 无关。
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
  build: {
    target: "es2021",
    outDir: "dist",
  },
});
