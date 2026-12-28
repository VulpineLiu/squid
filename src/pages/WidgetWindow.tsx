/* 悬浮工具栏窗口（index.html?view=widget）：实时卡片、顶部设置入口，以及
 * 双栏紧凑设置视图。所有改动都直接写入 widget_set。 */
import { useCallback, useEffect, useRef, useState } from "react";
import {
  getCurrentWindow,
  LogicalSize,
  PhysicalPosition,
} from "@tauri-apps/api/window";
import { WidgetPanels, useHistory } from "../components/WidgetPanels";
import { Select } from "../components/ui";
import { api } from "../lib/api";
import { messageFrom } from "../lib/format";
import type {
  Language,
  SystemSnapshot,
  WidgetCorner,
  WidgetPrefs,
} from "../types";

type PanelKey =
  | "panelRun"
  | "panelCpu"
  | "panelNetwork"
  | "panelDisk"
  | "panelStorage";

const PANELS: { key: PanelKey; en: string; zh: string }[] = [
  { key: "panelRun", en: "Status", zh: "运行状态" },
  { key: "panelCpu", en: "CPU", zh: "CPU" },
  { key: "panelNetwork", en: "Network", zh: "网络" },
  { key: "panelDisk", en: "Disk I/O", zh: "存储读写" },
  { key: "panelStorage", en: "Storage", zh: "存储空间" },
];

const INTERVALS = [2_000, 5_000, 10_000];

const CORNERS: { id: WidgetCorner; en: string; zh: string }[] = [
  { id: "top-right", en: "Top right", zh: "右上角" },
  { id: "top-left", en: "Top left", zh: "左上角" },
  { id: "bottom-right", en: "Bottom right", zh: "右下角" },
  { id: "bottom-left", en: "Bottom left", zh: "左下角" },
];

const IS_MACOS = /Mac/i.test(navigator.platform || navigator.userAgent);

interface ManualDrag {
  pointerId: number;
  handle: HTMLElement;
  startX: number;
  startY: number;
  latestX: number;
  latestY: number;
  origin: PhysicalPosition | null;
  scale: number;
  moved: boolean;
}

export function WidgetWindow() {
  const [prefs, setPrefs] = useState<WidgetPrefs | null>(null);
  const [snapshot, setSnapshot] = useState<SystemSnapshot | null>(null);
  const [open, setOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [opacityDraft, setOpacityDraft] = useState<number | null>(null);
  const [language, setLanguage] = useState<Language>(() =>
    (navigator.language || "en").toLowerCase().startsWith("zh") ? "zh" : "en",
  );
  const [history, bump] = useHistory();
  const windowRef = useRef(getCurrentWindow());
  const opacityRef = useRef<number | null>(null);
  const settingsButtonRef = useRef<HTMLButtonElement | null>(null);
  const dragStartRef = useRef(false);
  const dragSequenceRef = useRef(0);
  const manualDragRef = useRef<ManualDrag | null>(null);
  const patchSequenceRef = useRef(0);
  const zh = language === "zh";
  const t = (en: string, text: string) => (zh ? text : en);

  useEffect(() => {
    // The window is transparent; punch through the app's opaque body paint.
    document.documentElement.classList.add("widget-mode");
    return () => document.documentElement.classList.remove("widget-mode");
  }, []);

  useEffect(() => {
    let cancelled = false;
    let stop: (() => void) | null = null;
    void api
      .widgetGet()
      .then((view) => {
        if (cancelled) return;
        setPrefs(view.prefs);
        setLanguage(view.language);
        setError(null);
      })
      .catch((reason) => !cancelled && setError(messageFrom(reason)));
    void api
      .onWidgetSettings((next) => !cancelled && setPrefs(next))
      .then((unlisten) => {
        if (cancelled) unlisten();
        else stop = unlisten;
      });
    return () => {
      cancelled = true;
      stop?.();
    };
  }, []);

  const retryLoad = () => {
    setError(null);
    void api
      .widgetGet()
      .then((view) => {
        setPrefs(view.prefs);
        setLanguage(view.language);
      })
      .catch((reason) => setError(messageFrom(reason)));
  };

  useEffect(() => {
    if (!open) return;
    let live = true;
    void api
      .widgetGet()
      .then((view) => {
        if (live) setLanguage(view.language);
      })
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [open]);

  // Settings replace the live cards, so there is nothing to sample while they
  // are open. Closing the view immediately resumes with a fresh snapshot.
  const collapsed = Boolean(prefs?.collapsed);
  const intervalMs = prefs?.intervalMs ?? 2_000;
  const hasPanels = Boolean(prefs && PANELS.some((panel) => prefs[panel.key]));
  useEffect(() => {
    if (!prefs?.enabled || collapsed || open || !hasPanels) return;
    let live = true;
    const tick = async () => {
      if (!live || document.hidden) return;
      // Desktop-layer windows report `document.hidden` whenever another app
      // occludes them; ask Tauri whether the window is actually hidden.
      try {
        if ((await windowRef.current?.isVisible()) === false) return;
      } catch {
        /* older runtimes: keep sampling */
      }
      try {
        const next = await api.systemSnapshot(false);
        if (live) {
          setSnapshot(next);
          bump(next);
        }
      } catch {
        /* sampler busy — next beat will catch up */
      }
    };
    void tick();
    const timer = window.setInterval(() => void tick(), intervalMs);
    return () => {
      live = false;
      window.clearInterval(timer);
    };
  }, [bump, collapsed, hasPanels, intervalMs, open, prefs?.enabled]);

  const patch = useCallback((values: Parameters<typeof api.widgetSet>[0]) => {
    const sequence = ++patchSequenceRef.current;
    setError(null);
    return api
      .widgetSet(values)
      .then((next) => {
        if (sequence === patchSequenceRef.current) setPrefs(next);
        return next;
      })
      .catch((reason) => {
        if (sequence === patchSequenceRef.current) {
          opacityRef.current = null;
          setOpacityDraft(null);
          setError(messageFrom(reason));
        }
        return null;
      });
  }, []);

  useEffect(() => {
    if (opacityDraft !== null && prefs?.opacity === opacityDraft) {
      opacityRef.current = null;
      setOpacityDraft(null);
    }
  }, [opacityDraft, prefs?.opacity]);

  const updateOpacity = (value: number) => {
    opacityRef.current = value;
    setOpacityDraft(value);
  };

  const commitOpacity = () => {
    const value = opacityRef.current;
    opacityRef.current = null;
    if (value !== null && prefs && value !== prefs.opacity) {
      void patch({ opacity: value });
    }
  };

  // Last observed window position, used to distinguish a drag from a click.
  const lastPos = useRef<{ x: number; y: number } | null>(null);

  // Grow/shrink the window to the visible view so transparent space never
  // eats desktop clicks (scrollHeight is CSS px == LogicalSize units).
  // Only an actual height change may call setSize/redock: setSize answers
  // with a resize event that re-arms the observer, and redock round-trips
  // through widget_set → widget://settings → setPrefs. Without this gate the
  // two effects re-fire each other forever (IPC storm + a config write per
  // loop turn — the old "widget costs 3% CPU" bug).
  const rootRef = useRef<HTMLDivElement | null>(null);
  const lastFit = useRef(0);
  const ready = Boolean(prefs);
  useEffect(() => {
    const root = rootRef.current;
    if (!root) return;
    let frame = 0;
    const fit = () => {
      window.cancelAnimationFrame(frame);
      frame = window.requestAnimationFrame(() => {
        const height = Math.max(64, root.scrollHeight + 4);
        if (height === lastFit.current) return;
        lastFit.current = height;
        void windowRef.current
          ?.setSize(new LogicalSize(350, height))
          .then(() => {
            // Keep the widget anchored after the size change: redock runs
            // the backend maths, which re-corners a corner-docked widget and
            // keeps (clamped) a remembered drag spot — correct in both modes.
            void api
              .widgetSet({ redock: true })
              .then(() => {
                if (dragStartRef.current) return;
                void windowRef.current
                  ?.outerPosition()
                  .then((position) => {
                    if (!dragStartRef.current) lastPos.current = position;
                  })
                  .catch(() => undefined);
              })
              .catch(() => undefined);
          })
          .catch(() => {
            lastFit.current = 0;
          });
      });
    };
    const observer = new ResizeObserver(fit);
    observer.observe(root);
    fit();
    return () => {
      observer.disconnect();
      window.cancelAnimationFrame(frame);
    };
  }, [ready, collapsed, open]);

  const toggleSettings = () => {
    if (collapsed) {
      void patch({ collapsed: false }).then((next) => {
        if (next) setOpen(true);
      });
      return;
    }
    setOpen((value) => !value);
  };

  const closeSettings = () => {
    setOpen(false);
    window.requestAnimationFrame(() => settingsButtonRef.current?.focus());
  };

  const toggleCollapsed = () => {
    setOpen(false);
    void patch({ collapsed: !collapsed });
  };

  const persistDragPosition = useCallback(
    (sequence: number, delayMs = 350, allowWhileDragging = false) => {
      const commit = () => {
        if (
          sequence !== dragSequenceRef.current ||
          (!allowWhileDragging && dragStartRef.current)
        ) {
          return;
        }
        void windowRef.current
          ?.outerPosition()
          .then((position) => {
            const previous = lastPos.current;
            if (
              previous &&
              Math.abs(previous.x - position.x) < 5 &&
              Math.abs(previous.y - position.y) < 5
            ) {
              return;
            }
            lastPos.current = position;
            void patch({
              position: [position.x, position.y],
              keepPosition: true,
            });
          })
          .catch(() => undefined);
      };
      if (delayMs > 0) window.setTimeout(commit, delayMs);
      else commit();
    },
    [patch],
  );

  // Windows' native drag loop consumes mouseup, so the DOM event cannot be the
  // only way a drag gets persisted. Poll while the pointer started on the
  // titlebar and commit as soon as the window has moved and stayed put.
  const watchNativeDrag = useCallback(
    (sequence: number) => {
      const started = Date.now();
      let lastSeen: { x: number; y: number } | null = null;
      let stableTicks = 0;
      const poll = () => {
        if (sequence !== dragSequenceRef.current || !dragStartRef.current) return;
        void windowRef.current
          ?.outerPosition()
          .then((position) => {
            if (sequence !== dragSequenceRef.current || !dragStartRef.current) return;
            if (!lastPos.current) {
              lastPos.current = position;
            }
            const moved =
              Math.abs(lastPos.current.x - position.x) >= 5 ||
              Math.abs(lastPos.current.y - position.y) >= 5;
            if (moved) {
              if (
                lastSeen &&
                Math.abs(lastSeen.x - position.x) < 2 &&
                Math.abs(lastSeen.y - position.y) < 2
              ) {
                stableTicks += 1;
              } else {
                lastSeen = position;
                stableTicks = 1;
              }
              if (stableTicks >= 3) {
                persistDragPosition(sequence, 0, true);
                stableTicks = 0;
                lastSeen = null;
              }
            }
            if (Date.now() - started < 12_000) {
              window.setTimeout(poll, 120);
            } else {
              dragStartRef.current = false;
            }
          })
          .catch(() => {
            if (sequence === dragSequenceRef.current && dragStartRef.current) {
              window.setTimeout(poll, 120);
            }
          });
      };
      window.setTimeout(poll, 120);
    },
    [persistDragPosition],
  );

  // Persist a *real* drag after the pointer settles (the header is a native
  // drag region, so poll once shortly after mouseup). Mere clicks must not
  // pin the position: seed lastPos with the true current spot on mount, and
  // only persist once the window has actually moved (≥5 px). An earlier bug
  // let a click right after an RDP re-layout save the drifted mid-screen
  // spot as "the user's chosen position" forever.
  useEffect(() => {
    if (IS_MACOS) return;
    void windowRef.current
      ?.outerPosition()
      .then((position) => {
        lastPos.current = position;
      })
      .catch(() => undefined);
    const onDown = (event: MouseEvent) => {
      if (event.button !== 0) {
        dragStartRef.current = false;
        return;
      }
      const target = event.target instanceof Element ? event.target : null;
      const interactive = Boolean(
        target?.closest("button, input, select, textarea, a, label"),
      );
      dragStartRef.current = Boolean(
        target && !interactive && target.closest("[data-tauri-drag-region]"),
      );
      if (dragStartRef.current) {
        dragSequenceRef.current += 1;
        watchNativeDrag(dragSequenceRef.current);
      }
    };
    const onUp = () => {
      if (!dragStartRef.current) return;
      dragStartRef.current = false;
      persistDragPosition(dragSequenceRef.current);
    };
    window.addEventListener("mousedown", onDown, true);
    window.addEventListener("mouseup", onUp, true);
    return () => {
      window.removeEventListener("mousedown", onDown, true);
      window.removeEventListener("mouseup", onUp, true);
    };
  }, [persistDragPosition, watchNativeDrag]);

  // Tao's native drag request can arrive after macOS has already dispatched
  // the mouse-down, so it sees no current NSEvent and returns without moving.
  // Drive the borderless window directly from physical pointer deltas there.
  useEffect(() => {
    if (!IS_MACOS) return;
    const apply = (drag: ManualDrag) => {
      if (!drag.origin) return;
      const dx = Math.round((drag.latestX - drag.startX) * drag.scale);
      const dy = Math.round((drag.latestY - drag.startY) * drag.scale);
      if (!drag.moved && Math.abs(dx) < 3 && Math.abs(dy) < 3) return;
      drag.moved = true;
      void windowRef.current
        ?.setPosition(new PhysicalPosition(drag.origin.x + dx, drag.origin.y + dy))
        .catch(() => undefined);
    };
    const onPointerDown = (event: PointerEvent) => {
      if (event.button !== 0) return;
      const target = event.target instanceof Element ? event.target : null;
      if (
        !target ||
        target.closest("button, input, select, textarea, a, label") ||
        target.closest("[data-widget-drag-handle]") === null
      ) {
        return;
      }
      const handle = target.closest<HTMLElement>("[data-widget-drag-handle]");
      if (!handle) return;
      event.preventDefault();
      handle.setPointerCapture(event.pointerId);
      const drag: ManualDrag = {
        pointerId: event.pointerId,
        handle,
        startX: event.screenX,
        startY: event.screenY,
        latestX: event.screenX,
        latestY: event.screenY,
        origin: null,
        scale: window.devicePixelRatio || 1,
        moved: false,
      };
      manualDragRef.current = drag;
      dragStartRef.current = true;
      dragSequenceRef.current += 1;
      void windowRef.current
        ?.outerPosition()
        .then((origin) => {
          if (manualDragRef.current !== drag) return;
          drag.origin = origin;
          apply(drag);
        })
        .catch(() => {
          if (manualDragRef.current === drag) {
            manualDragRef.current = null;
            dragStartRef.current = false;
          }
        });
    };
    const onPointerMove = (event: PointerEvent) => {
      const drag = manualDragRef.current;
      if (!drag || drag.pointerId !== event.pointerId) return;
      event.preventDefault();
      drag.latestX = event.screenX;
      drag.latestY = event.screenY;
      apply(drag);
    };
    const finish = (event: PointerEvent) => {
      const drag = manualDragRef.current;
      if (!drag || drag.pointerId !== event.pointerId) return;
      if (drag.handle.hasPointerCapture(event.pointerId)) {
        drag.handle.releasePointerCapture(event.pointerId);
      }
      manualDragRef.current = null;
      dragStartRef.current = false;
      if (drag.moved) persistDragPosition(dragSequenceRef.current);
    };
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("pointermove", onPointerMove, true);
    window.addEventListener("pointerup", finish, true);
    window.addEventListener("pointercancel", finish, true);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("pointermove", onPointerMove, true);
      window.removeEventListener("pointerup", finish, true);
      window.removeEventListener("pointercancel", finish, true);
      manualDragRef.current = null;
      dragStartRef.current = false;
      dragSequenceRef.current += 1;
    };
  }, [persistDragPosition]);

  if (!prefs) {
    return (
      <div ref={rootRef} className="widget widget-window">
        <div className="wd-card wd-empty wd-loading-card">
          {error ? (
            <>
              <strong>
                {t("Couldn't load the floating toolbar", "悬浮工具栏加载失败")}
              </strong>
              <span>{error}</span>
              <button type="button" onClick={retryLoad}>
                {t("Try again", "重试")}
              </button>
            </>
          ) : (
            <span>{t("Loading…", "读取中…")}</span>
          )}
        </div>
      </div>
    );
  }

  const opacity = opacityDraft ?? prefs.opacity;
  const settingsVisible = open && !collapsed;

  return (
    <div
      ref={rootRef}
      className="widget widget-window"
      style={{ opacity: opacity / 100 }}
    >
      <div
        className="wd-card wd-head"
        data-widget-drag-handle
        data-tauri-drag-region={IS_MACOS ? "false" : "deep"}
      >
        <div className="wd-head-title">
          <span className="wd-head-dot" />
          <strong>{t("Live monitor", "实时监控")}</strong>
        </div>
        <span className="wd-head-spacer" />
        <button
          ref={settingsButtonRef}
          type="button"
          className={`wd-head-btn wd-head-settings ${settingsVisible ? "is-active" : ""}`}
          aria-label={t("Floating toolbar settings", "悬浮工具栏设置")}
          aria-expanded={settingsVisible}
          aria-controls={settingsVisible ? "widget-settings-panel" : undefined}
          title={t("Floating toolbar settings", "悬浮工具栏设置")}
          onClick={toggleSettings}
        >
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
            <path d="M4 7h10M18 7h2M4 12h2M10 12h10M4 17h13" />
            <circle cx="16" cy="7" r="2" />
            <circle cx="8" cy="12" r="2" />
            <circle cx="19" cy="17" r="2" />
          </svg>
          <span>{t("Settings", "设置")}</span>
        </button>
        <button
          type="button"
          className={`wd-head-btn wd-chevron ${collapsed ? "is-collapsed" : ""}`}
          aria-label={collapsed ? t("Expand", "展开") : t("Collapse", "折叠")}
          aria-expanded={!collapsed}
          title={collapsed ? t("Expand", "展开") : t("Collapse", "折叠")}
          onClick={toggleCollapsed}
        >
          <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round">
            <path d="m6 15 6-6 6 6" />
          </svg>
        </button>
      </div>

      {error && !settingsVisible ? (
        <div className="wd-card wd-inline-error" role="alert">
          {error}
        </div>
      ) : null}

      {settingsVisible ? (
        <div className="wd-card wd-settings" id="widget-settings-panel">
          <div className="wd-settings-head">
            <div>
              <h4>{t("Floating toolbar settings", "悬浮工具栏设置")}</h4>
              <span>{t("Changes save immediately", "更改会立即保存")}</span>
            </div>
            <button type="button" className="wd-settings-done" onClick={closeSettings}>
              {t("Done", "完成")}
            </button>
          </div>

          <div className="wd-settings-grid">
            <section className="wd-settings-col">
              <h5>{t("Visible panels", "显示面板")}</h5>
              <div className="wd-panel-list">
                {PANELS.map((panel) => (
                  <div className="wd-set-row wd-panel-row" key={panel.key}>
                    <span>{t(panel.en, panel.zh)}</span>
                    <button
                      type="button"
                      className={`wd-set-toggle ${prefs[panel.key] ? "is-on" : ""}`}
                      role="switch"
                      aria-checked={prefs[panel.key]}
                      aria-label={t(panel.en, panel.zh)}
                      onClick={() => void patch({ [panel.key]: !prefs[panel.key] })}
                    />
                  </div>
                ))}
              </div>
            </section>

            <section className="wd-settings-col">
              <h5>{t("Appearance & behavior", "外观与行为")}</h5>
              <label className="wd-field">
                <span>
                  {t("Opacity", "不透明度")} <b>{opacity}%</b>
                </span>
                <input
                  className="wd-range"
                  type="range"
                  min={90}
                  max={100}
                  step={1}
                  value={opacity}
                  aria-label={t("Opacity", "不透明度")}
                  onChange={(event) => updateOpacity(Number(event.target.value))}
                  onPointerUp={commitOpacity}
                  onKeyUp={commitOpacity}
                  onBlur={commitOpacity}
                />
              </label>
              <div className="wd-field">
                <span>{t("Update interval", "更新频率")}</span>
                <Select<number>
                  value={prefs.intervalMs}
                  options={INTERVALS.map((ms) => ({
                    value: ms,
                    label: t(`${ms / 1000}s`, `${ms / 1000} 秒`),
                  }))}
                  onChange={(intervalMs) => void patch({ intervalMs })}
                  label={t("Update interval", "更新频率")}
                  align="start"
                  placement="up"
                />
              </div>
              <div className="wd-field">
                <span>{t("Dock corner", "停靠位置")}</span>
                <Select<WidgetCorner>
                  value={prefs.corner}
                  options={CORNERS.map((corner) => ({
                    value: corner.id,
                    label: t(corner.en, corner.zh),
                  }))}
                  onChange={(corner) => void patch({ corner })}
                  label={t("Dock corner", "停靠位置")}
                  align="start"
                  placement="up"
                />
              </div>
              <div className="wd-set-row wd-compact-row">
                <span>{t("Remember collapse", "折叠记忆")}</span>
                <button
                  type="button"
                  className={`wd-set-toggle ${prefs.rememberCollapsed ? "is-on" : ""}`}
                  role="switch"
                  aria-checked={prefs.rememberCollapsed}
                  aria-label={t("Remember collapse", "折叠记忆")}
                  onClick={() =>
                    void patch({ rememberCollapsed: !prefs.rememberCollapsed })
                  }
                />
              </div>
            </section>
          </div>

          {error ? (
            <div className="wd-settings-error" role="alert">
              {error}
            </div>
          ) : null}

          <div className="wd-settings-footer">
            <span>{t("Reopen from the tray after closing", "关闭后可从托盘重新打开")}</span>
            <button
              type="button"
              className="wd-close-line"
              onClick={() => void patch({ enabled: false })}
            >
              {t("Close floating toolbar", "关闭悬浮工具栏")}
            </button>
          </div>
        </div>
      ) : collapsed ? null : hasPanels ? (
        <WidgetPanels snapshot={snapshot} prefs={prefs} history={history} zh={zh} />
      ) : (
        <div className="wd-card wd-empty">
          <strong>{t("No panels shown yet", "还没有显示面板")}</strong>
          <span>
            {t(
              "Open settings to choose what appears in the floating toolbar.",
              "打开设置，选择要在悬浮工具栏中显示的内容。",
            )}
          </span>
          <button type="button" onClick={() => setOpen(true)}>
            {t("Open settings", "打开设置")}
          </button>
        </div>
      )}
    </div>
  );
}
