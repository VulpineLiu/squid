import {
  AlertTriangle,
  AppWindow,
  ArrowRight,
  Boxes,
  CheckCircle2,
  ChevronRight,
  CircuitBoard,
  CircleGauge,
  Cpu,
  HardDrive,
  MemoryStick,
  MonitorCog,
  ScanSearch,
  ShieldQuestion,
  Sparkles,
  Waypoints,
} from "lucide-react";
import type { ReactNode } from "react";
import { useI18n } from "../i18n";
import { formatBytes, formatCount, formatMemory, percent } from "../lib/format";
import type { Bootstrap, SystemSnapshot, Volume } from "../types";
import type { ScanWorkspace } from "../hooks/useScanWorkspace";
import type { SecurityWorkspace } from "../hooks/useSecurityWorkspace";
import type { PageId } from "../types";
import { CategorySummary } from "../components/CleanupView";
import {
  Button,
  PageHeader,
  ProgressCard,
  Row,
  Section,
  Stat,
  UsageBar,
} from "../components/ui";

function greeting(lang: "zh" | "en"): string {
  const hour = new Date().getHours();
  if (lang === "zh") {
    if (hour < 6) return "夜深了";
    if (hour < 12) return "早上好";
    if (hour < 18) return "下午好";
    return "晚上好";
  }
  if (hour < 12) return "Good morning";
  if (hour < 18) return "Good afternoon";
  return "Good evening";
}

/// Windows mounts read `C:\`; everything else shows its own label.
function driveLabel(volume: Volume): string {
  return /^[A-Za-z]:/.exec(volume.mount_point)?.[0] ?? volume.mount_point;
}

function SpecRow({
  icon,
  label,
  value,
  t,
}: {
  icon: ReactNode;
  label: string;
  value: string;
  t: (en: string, zh: string) => string;
}) {
  return (
    <Row
      className="spec-row"
      leading={<span className="spec-icon">{icon}</span>}
      title={label}
      detail={<span title={value || undefined}>{value || t("—", "—")}</span>}
    />
  );
}

function SecurityStrip({
  security,
  onNavigate,
}: {
  security: SecurityWorkspace;
  onNavigate: (page: PageId) => void;
}) {
  const { t } = useI18n();
  const status = security.status;

  if (!status) {
    return (
      <section className="security-strip tone-neutral">
        <span className="metric-icon">
          <ShieldQuestion size={18} />
        </span>
        <div className="quick-copy">
          <strong>
            {security.error
              ? t("Security status unavailable", "安全状态读取失败")
              : t("Reading security status…", "正在读取安全状态…")}
          </strong>
        </div>
        {security.error ? (
          <Button size="sm" onClick={() => void security.refresh()}>
            {t("Retry", "重试")}
          </Button>
        ) : null}
      </section>
    );
  }

  const scan = status.scan;
  const findings = status.confirmed + status.suspicious;
  const incomplete = Boolean(scan && !scan.coverageComplete);
  const tone =
    status.confirmed > 0
      ? "danger"
      : status.suspicious > 0 || incomplete
        ? "warning"
        : scan
          ? "success"
          : "neutral";
  const headline =
    status.confirmed > 0 && status.suspicious > 0
      ? t(
          `${status.confirmed} confirmed and ${status.suspicious} suspicious`,
          `${status.confirmed} 项已确认、${status.suspicious} 项可疑`,
        )
      : status.confirmed > 0
        ? t(
            `${status.confirmed} confirmed finding${status.confirmed === 1 ? "" : "s"}`,
            `${status.confirmed} 项已确认发现`,
          )
        : status.suspicious > 0
          ? t(
              `${status.suspicious} suspicious item${status.suspicious === 1 ? "" : "s"}`,
              `${status.suspicious} 项可疑项目`,
            )
          : !scan
            ? t("No security scan yet", "尚未进行安全扫描")
            : incomplete
              ? t("Last scan had limited coverage", "上次扫描覆盖范围受限")
              : t("Last scan found no threats", "上次扫描未发现威胁");

  return (
    <section className={`security-strip tone-${tone}`}>
      <span className="metric-icon">
        {findings > 0 ? (
          <AlertTriangle size={18} />
        ) : scan ? (
          <CheckCircle2 size={18} />
        ) : (
          <ShieldQuestion size={18} />
        )}
      </span>
      <div className="quick-copy">
        <strong>{headline}</strong>
      </div>
      <Button
        variant={findings > 0 ? "danger" : "primary"}
        size="sm"
        icon={findings > 0 ? <ArrowRight size={14} /> : <ScanSearch size={14} />}
        onClick={() => {
          if (findings > 0) onNavigate("security");
          else void security.start("quick");
        }}
      >
        {findings > 0
          ? t("View findings", "查看发现")
          : scan
            ? t("Scan again", "重新扫描")
            : t("Scan for malware", "扫描恶意软件")}
      </Button>
    </section>
  );
}

export function OverviewPage({
  bootstrap,
  snapshot,
  cleanup,
  purge,
  security,
  onNavigate,
  onOpenSpaceTab,
}: {
  bootstrap: Bootstrap;
  snapshot: SystemSnapshot | null;
  cleanup: ScanWorkspace;
  purge: ScanWorkspace;
  security: SecurityWorkspace;
  onNavigate: (page: PageId) => void;
  /** Deep-link into a 空间清理 hub tab (重复文件 / 大文件). */
  onOpenSpaceTab?: (tab: "junk" | "dups" | "big") => void;
}) {
  const { t, lang } = useI18n();
  const volumes = snapshot?.volumes ?? [];
  const rootVolume = volumes.find((candidate) => candidate.is_root) ?? volumes[0] ?? null;
  const memoryInstalled = snapshot
    ? Math.max(snapshot.memory.installed, snapshot.memory.total)
    : 0;
  const memoryReserved = snapshot
    ? Math.max(0, memoryInstalled - snapshot.memory.total)
    : 0;
  const scanned = Boolean(cleanup.result || purge.result);
  const scanning = cleanup.scanning || purge.scanning;
  const found = [cleanup, purge].reduce(
    (sum, workspace) =>
      sum +
      (workspace.result
        ? workspace.result.items
            .filter((item) => !item.lock)
            .reduce((total, item) => total + item.onDisk, 0)
        : 0),
    0,
  );
  // 智能扫描 is an entry point, not a resident process: the moment it is
  // pressed we hand the page over to 空间清理 and launch both scan stages
  // there (SpacePage owns the settings — age threshold, auto-discovery).
  // A finished scan keeps the button as a shortcut back to the results.
  const smartScan = () => {
    onNavigate("space");
    if (!scanned && !scanning) {
      void cleanup.runScan().then((completed) => {
        if (!completed) return;
        return purge.runScan({
          // Empty = engine auto-discovery of project containers.
          roots: [],
          minAgeDays: bootstrap.settings.purgeMinAgeDays || 7,
          force: false,
        });
      });
    }
  };

  const hardware = bootstrap.hardwareInfo;
  const ramBrands = [
    ...new Set(hardware.memory_sticks.map((stick) => stick.manufacturer).filter(Boolean)),
  ].join(" / ");
  const ramSpeed = hardware.memory_sticks.reduce(
    (top, stick) => Math.max(top, stick.speed_mhz),
    0,
  );
  const specs = {
    os: bootstrap.osVersion,
    board: hardware.board || bootstrap.hardware,
    cpu: snapshot
      ? `${snapshot.cpu.brand} · ${snapshot.cpu.physical_cores} ${t("cores", "核")} / ${
          snapshot.cpu.logical_cores
        } ${t("threads", "线程")}`
      : hardware.cpu_model,
    memory:
      [
        memoryInstalled ? formatMemory(memoryInstalled) : "",
        ramBrands,
        ramSpeed ? `${ramSpeed} MT/s` : "",
      ]
        .filter(Boolean)
        .join(" · ") || (memoryReserved ? formatMemory(memoryInstalled) : ""),
    disk:
      [
        [hardware.disk_vendor, hardware.disk_model].filter(Boolean).join(" "),
        hardware.disk_size_bytes ? formatBytes(hardware.disk_size_bytes) : "",
        hardware.disk_bus,
      ]
        .filter(Boolean)
        .join(" · "),
    gpu:
      [
        hardware.gpu_model &&
        hardware.gpu_model.toLowerCase().startsWith(hardware.gpu_vendor.toLowerCase())
          ? hardware.gpu_model
          : [hardware.gpu_vendor, hardware.gpu_model].filter(Boolean).join(" "),
        hardware.gpu_vram_bytes ? formatBytes(hardware.gpu_vram_bytes) : "",
      ]
        .filter(Boolean)
        .join(" · "),
  };

  return (
    <div className="page overview-page">
      <PageHeader
        eyebrow={`${greeting(lang)} · ${bootstrap.osName}`}
        title={t("Overview", "概览")}
      />

      <section className="overview-hero">
        <div className="overview-hero-copy">
          <h2>
            {scanned
              ? t(`${formatBytes(found)} ready to clean`, `可清理 ${formatBytes(found)}`)
              : t("Find items to clean", "查找可清理项目")}
          </h2>
          <p>
            {t(
              "Scans rebuildable caches, logs and build leftovers. Documents and locked files stay untouched.",
              "扫描可重建的缓存、日志与构建残留；不会改动你的文档和锁定文件。",
            )}
          </p>
          <div className="hero-actions">
            <Button
              variant="primary"
              icon={scanned ? <ArrowRight size={16} /> : <ScanSearch size={16} />}
              onClick={smartScan}
              disabled={scanning}
            >
              {scanned
                ? t("Choose what to clean", "选择清理项目")
                : t("Start a smart scan", "开始智能扫描")}
            </Button>
            <Button
              variant="primary"
              icon={<CircleGauge size={16} />}
              onClick={() => onNavigate("system")}
            >
              {t("Real-time monitor", "实时监控")}
            </Button>
          </div>
          <div className="hero-assurances">
            <span>{t("Runs locally", "本地运行")}</span>
            <span>{t("Re-checked before deletion", "删除前复核")}</span>
            <span>{t("History recorded", "记录到历史记录")}</span>
          </div>
        </div>

        <div className="overview-specs">
          <span className="specs-kicker">{t("This machine", "本机配置")}</span>
          <SpecRow
            icon={<MonitorCog size={15} />}
            label={t("System", "操作系统")}
            value={specs.os}
            t={t}
          />
          <SpecRow
            icon={<CircuitBoard size={15} />}
            label={t("Motherboard", "主板")}
            value={specs.board}
            t={t}
          />
          <SpecRow
            icon={<Cpu size={15} />}
            label={t("Processor", "处理器")}
            value={specs.cpu}
            t={t}
          />
          <SpecRow
            icon={<MemoryStick size={15} />}
            label={t("Memory", "内存")}
            value={specs.memory}
            t={t}
          />
          <SpecRow
            icon={<HardDrive size={15} />}
            label={t("Primary disk", "主硬盘")}
            value={specs.disk}
            t={t}
          />
          <SpecRow
            icon={<Waypoints size={15} />}
            label={t("Graphics", "显卡")}
            value={specs.gpu}
            t={t}
          />
        </div>
      </section>

      {security.scanning ? (
        <ProgressCard
          progress={security.progress}
          title={t("Scanning for malware…", "正在扫描恶意软件…")}
          compact
          onCancel={() => void security.cancel()}
        />
      ) : (
        <SecurityStrip security={security} onNavigate={onNavigate} />
      )}

      {scanning ? (
        <ProgressCard
          progress={cleanup.progress ?? purge.progress}
          title={t("Scanning for cleanup items…", "正在查找可清理项目…")}
          onCancel={() => void (cleanup.scanning ? cleanup.cancel() : purge.cancel())}
        />
      ) : null}

      {scanned && !scanning ? (
        <Section
          className="overview-found"
          title={t("What the scan found", "扫描发现")}
          actions={
            <Button variant="ghost" size="sm" onClick={() => onNavigate("space")}>
              {t("Open space cleaning", "打开空间清理")}
              <ChevronRight size={14} />
            </Button>
          }
        >
          {cleanup.result ? (
            <CategorySummary
              result={cleanup.result}
              selected={cleanup.selected}
              onToggle={cleanup.toggleCategory}
              onInspect={() => onNavigate("space")}
            />
          ) : null}
        </Section>
      ) : null}

      <section className="overview-metrics">
        <Section
          className="overview-panel overview-performance"
          icon={<CircleGauge size={16} />}
          title={t("Live performance", "运行状态")}
        >
          <div className="stat-row overview-stat-row">
            <Stat
              icon={<Cpu size={15} />}
              label={t("Processor", "处理器")}
              value={`${Math.round(snapshot?.cpu.total ?? 0)}%`}
              hint={
                snapshot
                  ? `${snapshot.cpu.physical_cores} ${t("cores", "核")} / ${snapshot.cpu.logical_cores} ${t("threads", "线程")}`
                  : t("Sampling…", "正在采样…")
              }
            >
              <UsageBar used={snapshot?.cpu.total ?? 0} total={100} tone="blue" />
              <small className="stat-note">
                {snapshot?.cpu.brand || t("Processor details unavailable", "暂无处理器信息")}
              </small>
            </Stat>
            <Stat
              icon={<Boxes size={15} />}
              label={t("Memory", "内存")}
              value={`${Math.round(
                snapshot ? percent(snapshot.memory.used, snapshot.memory.total) : 0,
              )}%`}
              hint={
                snapshot
                  ? `${formatMemory(snapshot.memory.used)} / ${formatMemory(memoryInstalled)}`
                  : t("Sampling…", "正在采样…")
              }
            >
              <UsageBar
                used={snapshot ? percent(snapshot.memory.used, snapshot.memory.total) : 0}
                total={100}
                tone="violet"
              />
              <small className="stat-note">
                {memoryReserved > 0
                  ? t(
                      `Hardware reserved (integrated graphics): ${formatMemory(memoryReserved)}`,
                      `硬件保留（含核显）：${formatMemory(memoryReserved)}`,
                    )
                  : snapshot
                    ? t(
                        `${formatCount(snapshot.processes)} processes running`,
                        `${formatCount(snapshot.processes)} 个进程正在运行`,
                      )
                    : t("Reading activity", "正在读取活动")}
              </small>
            </Stat>
          </div>
        </Section>
        <Section
          className="overview-panel overview-storage"
          icon={<HardDrive size={16} />}
          title={t("Storage", "存储空间")}
          hint={
            volumes.length > 0
              ? t(`${volumes.length} drives`, `${volumes.length} 个分区`)
              : t("Reading volumes…", "正在读取磁盘…")
          }
        >
          <div className="row-list">
            {volumes.slice(0, 4).map((volume) => {
              const usedPercent = percent(volume.total - volume.free, volume.total);
              return (
                <Row
                  key={volume.mount_point}
                  title={
                    <span title={volume.name || undefined}>{driveLabel(volume)}</span>
                  }
                  subtitle={t(
                    `total ${formatBytes(volume.total)} · ${formatBytes(volume.free)} free`,
                    `总 ${formatBytes(volume.total)} · 可用 ${formatBytes(volume.free)}`,
                  )}
                  trailing={<b>{Math.round(usedPercent)}%</b>}
                >
                  <UsageBar
                    used={usedPercent}
                    total={100}
                    tone={usedPercent > 85 ? "red" : "green"}
                  />
                </Row>
              );
            })}
          </div>
        </Section>
        <Section
          className="overview-panel overview-shortcuts"
          icon={<Sparkles size={16} />}
          title={t("Shortcuts", "快捷入口")}
        >
          <div className="row-list">
            <Row
              leading={
                <span className="quick-icon">
                  <AppWindow size={18} />
                </span>
              }
              title={t("Uninstall apps", "卸载应用")}
              trailing={<ChevronRight size={16} />}
              onClick={() => onNavigate("applications")}
            />
            <Row
              leading={
                <span className="quick-icon">
                  <HardDrive size={18} />
                </span>
              }
              title={t("Large files", "大文件")}
              trailing={<ChevronRight size={16} />}
              onClick={() => onOpenSpaceTab?.("big")}
            />
            <Row
              leading={
                <span className="quick-icon">
                  <Sparkles size={18} />
                </span>
              }
              title={t("Space cleaning", "空间清理")}
              trailing={<ChevronRight size={16} />}
              onClick={smartScan}
            />
          </div>
        </Section>
      </section>
    </div>
  );
}
