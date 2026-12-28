import {
  Archive,
  Disc3,
  Cloud,
  FileQuestion,
  FileVideo,
  HardDrive,
  Lock,
  MapPin,
  Package,
  ScanSearch,
  ShieldAlert,
  Trash2,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import * as apiClient from "../lib/api";
import { subscribeJobProgress } from "../lib/api";
import { useI18n } from "../i18n";
import { ageLabel, formatBytes, formatCount, messageFrom } from "../lib/format";
import {
  Badge,
  Button,
  Checkbox,
  EmptyState,
  IconButton,
  InlineError,
  Notice,
  PageHeader,
  ProgressCard,
  Row,
  Segmented,
  Toolbar,
  useToast,
} from "../components/ui";
import { CleanBar } from "../components/CleanBar";
import type { DeleteResult, JobProgress, LargeFile } from "../types";

const THRESHOLDS = [
  { value: 100 * 1024 * 1024, label: "≥100MB" },
  { value: 500 * 1024 * 1024, label: "≥500MB" },
  { value: 1024 * 1024 * 1024, label: "≥1GB" },
];

const CLASSES = [
  { id: "all", en: "All", zh: "全部", icon: HardDrive },
  { id: "video", en: "Video", zh: "视频", icon: FileVideo },
  { id: "archive", en: "Archives", zh: "归档", icon: Archive },
  { id: "installer", en: "Installers", zh: "安装包", icon: Package },
  { id: "image", en: "Disk images", zh: "镜像/VHD", icon: Disc3 },
];

const CLASS_ICON: Record<LargeFile["class"], typeof HardDrive> = {
  video: FileVideo,
  archive: Archive,
  installer: Package,
  image: Disc3,
  other: HardDrive,
};

/** 休眠判定沿用清理页口径：180 天无修改即值得标记。 */
const DORMANT_SECS = 180 * 86_400;

export function LargeFilesPage({
  embedded = false,
  onBadge,
  onHistory,
}: {
  /** Rendered inside 空间清理 hub: page title hides, stats flow to onBadge. */
  embedded?: boolean;
  onBadge?: (value: string | null) => void;
  /** Jump to 历史记录 for an undo. */
  onHistory?: () => void;
} = {}) {
  const { t, lang, bin } = useI18n();
  const { push } = useToast();
  const [files, setFiles] = useState<LargeFile[] | null>(null);
  const [scope, setScope] = useState<string[]>([]);
  const [threshold, setThreshold] = useState(500 * 1024 * 1024);
  const [klass, setKlass] = useState("all");
  const [hideCritical, setHideCritical] = useState(true);
  const [scanning, setScanning] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [progress, setProgress] = useState<JobProgress | null>(null);
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [confirming, setConfirming] = useState(false);
  const [cleanDone, setCleanDone] = useState<
    { outcome: DeleteResult; elapsedMs: number } | null
  >(null);
  const job = useRef<string | null>(null);

  const run = useCallback(async () => {
    if (scanning) return;
    const id = crypto.randomUUID?.() ?? String(Date.now());
    job.current = id;
    setScanning(true);
    setError(null);
    setFiles(null);
    setPicked(new Set());
    setProgress(null);
    const stop = await subscribeJobProgress(id, (event) => {
      if (event.event === "metered") {
        setProgress(event);
      } else if (event.event === "tick" || event.event === "phase") {
        setProgress(event);
      }
    });
    try {
      const found = await apiClient.api.largeFilesScan(
        id,
        scope,
        threshold,
        klass === "all" ? null : klass,
      );
      setFiles(found);
    } catch (reason) {
      if (!messageFrom(reason).toLowerCase().includes("cancel")) {
        setError(messageFrom(reason));
      }
    } finally {
      stop();
      setScanning(false);
      job.current = null;
    }
  }, [klass, scanning, scope, threshold]);

  const visible = useMemo(() => {
    if (!files) return null;
    return files.filter((file) => !hideCritical || !file.maybeMounted);
  }, [files, hideCritical]);

  const totalBytes = visible?.reduce((sum, file) => sum + file.size, 0) ?? 0;
  const pickedBytes = visible
    ?.filter((file) => picked.has(file.path))
    .reduce((sum, file) => sum + file.size, 0) ?? 0;
  const pickedCount = picked.size;

  // Hub badge: found files, or null before a scan.
  useEffect(() => {
    if (!embedded || !onBadge) return;
    onBadge(
      visible && visible.length > 0
        ? t(
            `${formatCount(visible.length)} files · ${formatBytes(totalBytes)}`,
            `${formatCount(visible.length)} 个 · ${formatBytes(totalBytes)}`,
          )
        : null,
    );
  }, [embedded, onBadge, t, totalBytes, visible]);

  const toggle = (path: string) => {
    setPicked((current) => {
      const next = new Set(current);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });
  };

  const confirmDelete = async () => {
    const id = crypto.randomUUID?.() ?? String(Date.now());
    job.current = id;
    setDeleting(true);
    setProgress(null);
    const stop = await subscribeJobProgress(id, (event) => {
      if (event.event === "tick" || event.event === "deleted") setProgress(event);
    });
    const startedAt = Date.now();
    try {
      const outcome = await apiClient.api.largeFilesDelete(id, [...picked], "trash");
      setFiles((current) => current?.filter((f) => !picked.has(f.path)) ?? null);
      setPicked(new Set());
      setConfirming(false);
      setCleanDone({ outcome, elapsedMs: Date.now() - startedAt });
      push(
        lang === "zh"
          ? `已将 ${outcome.removed} 个大文件移入${bin}（${formatBytes(outcome.freed)}），可在「历史记录」还原`
          : `Moved ${outcome.removed} files to ${bin} (${formatBytes(outcome.freed)}) — restore from History`,
        "success",
      );
    } catch (reason) {
      setError(messageFrom(reason));
    } finally {
      stop();
      setDeleting(false);
      job.current = null;
    }
  };

  const now = Date.now();

  return (
    <div className={`page is-stacked bigfiles-page ${embedded ? "is-embedded" : ""}`}>
      {embedded ? null : (
        <PageHeader
          title={t("Large files", "大文件")}
        />
      )}
      {error ? <InlineError message={error} onDismiss={() => setError(null)} /> : null}

      <section className="bigfiles-config">
        <span className="dup-config-label">{t("Scope", "范围")}</span>
        <Segmented
          value={scope.length === 1 ? scope[0] : ""}
          label={t("Scope", "范围")}
          onChange={(next) => setScope(next ? [next] : [])}
          options={[
            { value: "", label: t("All local drives", "全部本地磁盘") },
            ...["C:", "D:", "E:"].map((drive) => ({
              value: `${drive}\\`,
              label: drive,
            })),
          ]}
        />
        <span className="dup-config-label">{t("At least", "阈值")}</span>
        <Segmented
          value={threshold}
          label={t("At least", "阈值")}
          onChange={setThreshold}
          options={THRESHOLDS.map((option) => ({
            value: option.value,
            label: option.label,
          }))}
        />
        <span className="dup-config-label">{t("Type", "类型")}</span>
        <Segmented
          value={klass}
          label={t("Type", "类型")}
          onChange={setKlass}
          options={CLASSES.map((option) => {
            const Icon = option.icon;
            return {
              value: option.id,
              label: (
                <>
                  <Icon size={12} /> {lang === "zh" ? option.zh : option.en}
                </>
              ),
            };
          })}
        />
        <Button
          size="lg"
          variant="primary"
          className="scan-cta"
          icon={<ScanSearch size={16} />}
          onClick={() => void run()}
          disabled={scanning || deleting}
        >
          {scanning
            ? t("Scanning…", "扫描中…")
            : files
              ? t("Rescan", "重新扫描")
              : t("Start scan", "开始扫描")}
        </Button>
      </section>

      {scanning ? (
        <ProgressCard
          progress={progress}
          title={t("Scanning for large files", "正在查找大文件")}
          onCancel={() => {
            if (job.current) void apiClient.api.cancelJob(job.current);
          }}
        />
      ) : null}

      {deleting ? (
        <CleanBar
          spec={{ phase: "busy" }}
          progress={progress}
          noun={["个大文件", "files"]}
          mode="trash"
          onHistory={() => onHistory?.()}
          onDismiss={() => undefined}
        />
      ) : null}

      {!deleting && cleanDone ? (
        <CleanBar
          spec={{ phase: "done", outcome: cleanDone.outcome, elapsedMs: cleanDone.elapsedMs }}
          progress={null}
          noun={["个大文件", "files"]}
          mode="trash"
          onHistory={() => onHistory?.()}
          onDismiss={() => setCleanDone(null)}
          onRescan={() => void run()}
        />
      ) : null}

      {!files && !scanning ? (
        <EmptyState
          icon={<FileQuestion size={26} />}
          title={t("Not scanned yet", "尚未扫描")}
          description={t(
            "Lists files at or above the threshold, largest first.",
            "按体积门槛列出文件，并从大到小排序。",
          )}
        />
      ) : null}

      {visible && visible.length === 0 && !scanning ? (
        <EmptyState
          icon={<HardDrive size={26} />}
          title={t("No files above the threshold", "没有超过阈值的大文件")}
          description={t(
            "Try a lower size floor or another scope.",
            "可以调低体积门槛或更换扫描范围再试。",
          )}
        />
      ) : null}

      {visible && visible.length > 0 ? (
        <>
          <Toolbar className="bigfiles-list-head">
            <div className="toolbar-copy">
              <b>
                {formatCount(visible.length)} {t("large files", "个大文件")} ·{" "}
                <span className="is-accent">{formatBytes(totalBytes)}</span>
              </b>
              {pickedCount > 0 ? (
                <small>
                  {t(
                    `${pickedCount} selected · ${formatBytes(pickedBytes)} → ${bin}`,
                    `已选 ${pickedCount} 项 · ${formatBytes(pickedBytes)} → 移入${bin}`,
                  )}
                </small>
              ) : (
                <small>
                  {t(
                    "Dormant: 180 days untouched. Disk images may be in use and are hidden by default.",
                    "180 天未修改会标记为休眠；可能占用的磁盘镜像默认隐藏。",
                  )}
                </small>
              )}
            </div>
            <div className="toolbar-group">
            <label className="toggle-label">
              <Checkbox
                checked={hideCritical}
                onChange={() => setHideCritical((v) => !v)}
                label={t("Hide disk images", "隐藏磁盘镜像")}
              />
              <span>{t("Hide disk images", "隐藏磁盘镜像")}</span>
            </label>
            <Button
              variant="danger"
              disabled={pickedCount === 0 || deleting}
              onClick={() => setConfirming(true)}
            >
              <Trash2 size={14} />
              <span>{t("Clean selected", "清理已选")}</span>
            </Button>
            </div>
          </Toolbar>
          {confirming ? (
            <Notice
              tone="danger"
              icon={<ShieldAlert size={15} />}
              actions={
                <>
                  <Button onClick={() => setConfirming(false)}>{t("Cancel", "取消")}</Button>
                  <Button
                    variant="danger"
                    disabled={deleting}
                    onClick={() => void confirmDelete()}
                  >
                    {deleting ? t("Cleaning…", "清理中…") : t("Confirm", "确认清理")}
                  </Button>
                </>
              }
            >
              <b>
                {lang === "zh"
                  ? `将 ${pickedCount} 个大文件（${formatBytes(pickedBytes)}）移入${bin}？`
                  : `Move ${pickedCount} files (${formatBytes(pickedBytes)}) to ${bin}?`}
              </b>
              <br />
              {t(
                `Restore from History while they remain in ${bin}.`,
                `${bin}清空前，可随时在「历史记录」还原。`,
              )}
            </Notice>
          ) : null}
          <div className="row-list bigfiles-list">
            {visible.map((file, index) => {
              const Icon = CLASS_ICON[file.class] ?? HardDrive;
              const dormant =
                file.modifiedMs > 0 && (now - file.modifiedMs) / 1000 > DORMANT_SECS;
              return (
                <Row
                  key={file.path}
                  className="bigfile-row"
                  selected={picked.has(file.path)}
                  leading={
                    <span className="space-cat-lead">
                      <Checkbox
                        checked={picked.has(file.path)}
                        onChange={() => toggle(file.path)}
                        label={file.displayPath}
                      />
                      <span className="bigfile-index">
                        {String(index + 1).padStart(2, "0")}
                      </span>
                      <span className="bigfile-icon">
                        <Icon size={15} />
                      </span>
                    </span>
                  }
                  title={file.path.split(/[\\/]/).pop()}
                  tags={
                    <>
                      {dormant ? (
                        <Badge tone="warning">
                          {ageLabel((now - file.modifiedMs) / 1000, lang)}
                        </Badge>
                      ) : null}
                      {file.cloudHint ? (
                        <Badge tone="info">
                          <Cloud size={11} /> {t("Cloud copy may exist", "可能有网盘副本")}
                        </Badge>
                      ) : null}
                      {file.maybeMounted ? (
                        <Badge
                          tone="neutral"
                          title={t(
                            "May be in use by Hyper-V/WSL",
                            "可能正被 Hyper-V/WSL 使用",
                          )}
                        >
                          <Lock size={11} /> {t("Possibly in use", "可能占用")}
                        </Badge>
                      ) : null}
                    </>
                  }
                  detail={file.displayPath}
                  trailing={
                    <>
                      <span className="bigfile-size">{formatBytes(file.size)}</span>
                      <IconButton
                        label={t("Show in folder", "在文件夹中显示")}
                        onClick={() =>
                          void apiClient.api.revealPath(file.path).catch(() => undefined)
                        }
                      >
                        <MapPin size={12} />
                      </IconButton>
                    </>
                  }
                />
              );
            })}
          </div>
        </>
      ) : null}
    </div>
  );
}
