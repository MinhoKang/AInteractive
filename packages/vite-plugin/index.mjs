import { readFileSync, statSync } from "node:fs";

function stamp(file) {
  const stat = statSync(file, { throwIfNoEntry: false });
  return stat && [stat.ino, stat.mtimeMs, stat.size].join(":");
}

export function ainteractive(options = {}) {
  const origin = new URL(options.parentOrigin ?? "http://localhost:4310");
  if (!["http:", "https:"].includes(origin.protocol))
    throw new Error("부모 화면 출처가 올바르지 않습니다.");
  const segments = options.staticSegments ?? [];
  if (
    !Array.isArray(segments) ||
    segments.some(
      (part) => typeof part !== "string" || !/^[a-z][a-z_-]{0,47}$/.test(part),
    )
  )
    throw new Error(
      "고정 경로 조각은 영문 소문자로 시작하고 소문자, 하이픈, 밑줄만 포함해야 합니다 (최대 48자).",
    );
  const args = JSON.stringify([origin.origin, segments]);
  const files = new Map();
  let src = "";
  let source;
  return {
    name: "ainteractive",
    apply: "serve",
    configureServer(server) {
      files.clear();
      src = server.config.root + "/src/";
      source = undefined;
    },
    load(id) {
      if (src && id.startsWith(src)) {
        const file = id.split("?", 1)[0];
        const version = stamp(file);
        if (version) files.set(file, version);
      }
    },
    transformIndexHtml(_html, context) {
      if (!context.server) return;
      // 파일을 통째로 교체하면 감시 이벤트가 누락될 수 있다.
      for (const [file, version] of files) {
        if (version !== stamp(file)) {
          files.delete(file);
          context.server.environments.client.moduleGraph.onFileChange(file);
        }
      }
      if (!source) {
        const asset = (name) =>
          readFileSync(new URL("../../public/pkg/" + name, import.meta.url), "base64");
        source = `import { initSync, install } from "data:text/javascript;base64,${asset("inspector.js")}";
if (window.parent !== window) {
  const bytes = Uint8Array.from(atob("${asset("inspector_bg.wasm")}"), c => c.charCodeAt(0));
  initSync({ module: bytes });
  install(...${args});
}`;
      }
      return [
        {
          tag: "script",
          attrs: { type: "module", "data-ainteractive": "" },
          injectTo: "head-prepend",
          children: source,
        },
      ];
    },
  };
}
