/* Why a skipped item stayed behind — the same taxonomy the 空间清理 result
 * view uses, now shared with the in-place clean banners on every page. */
export interface SkipGroup {
  key: string;
  title: [string, string];
  hint: [string, string];
  action?: "rescan";
}

export function skipGroupOf(reason: string): SkipGroup {
  const lower = reason.toLowerCase();
  if (lower.includes("running") || lower.includes("占用")) {
    return {
      key: "running",
      title: ["App is running", "应用正在运行"],
      hint: [
        "Close these apps and rescan to select them.",
        "关闭这些应用后重新扫描，即可再次选中。",
      ],
      action: "rescan",
    };
  }
  if (lower.includes("admin") || lower.includes("管理员")) {
    return {
      key: "admin",
      title: ["Administrator permission required", "需要管理员权限"],
      hint: [
        "Restart Squid as administrator, then clean these items.",
        "以管理员身份重新启动 Squid 后再清理这批项目。",
      ],
      action: "rescan",
    };
  }
  if (lower.includes("已不存在") || lower.includes("no longer") || lower.includes("missing")) {
    return {
      key: "gone",
      title: ["Disappeared after scan", "扫描后已消失"],
      hint: [
        "These paths were already gone before cleanup started.",
        "这些路径在清理开始前就已经不存在，无需处理。",
      ],
    };
  }
  if (lower.includes("whitelist")) {
    return {
      key: "whitelist",
      title: ["Matched a protected location", "命中受保护位置"],
      hint: [
        "Remove the matching entry under Settings → Protected locations before cleaning.",
        "请在「设置 → 受保护的位置」中移除对应条目后再清理。",
      ],
    };
  }
  return {
    key: "protected",
    title: ["Protected by the safety policy", "受安全策略保护"],
    hint: [
      "These folders may contain your own files even if they look like caches, so Squid will not delete them.",
      "这些目录看似缓存，但可能包含你自己的文件，Squid 不会删除。",
    ],
  };
}

/** "占用中 5 · 需要管理员 2" — the skipped-reason tally the amber banner
 * shows under its headline. */
export function skipTally(
  skipped: { reason: string }[],
  lang: "zh" | "en",
): string {
  const counts = new Map<string, number>();
  for (const row of skipped) {
    const group = skipGroupOf(row.reason);
    const title = group.title[lang === "zh" ? 1 : 0];
    counts.set(title, (counts.get(title) ?? 0) + 1);
  }
  return [...counts.entries()].map(([title, count]) => `${title} ${count}`).join(" · ");
}

/** Elapsed labels for the done banner, e.g. 41s / 1m 12s or 41 秒 / 1 分 12 秒. */
export function formatDuration(ms: number, lang: "zh" | "en"): string {
  const seconds = Math.max(1, Math.round(ms / 1000));
  if (lang === "zh") {
    if (seconds < 60) return `${seconds} 秒`;
    return `${Math.floor(seconds / 60)} 分 ${seconds % 60} 秒`;
  }
  if (seconds < 60) return `${seconds}s`;
  return `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
}
