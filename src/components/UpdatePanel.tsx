import {
  Check,
  Download,
  LoaderCircle,
  Monitor,
  PackageOpen,
  RefreshCw,
  Rss,
  ShieldCheck,
  Sparkles,
  X,
} from "lucide-react";
import { useI18n } from "../i18n";
import { formatBytes } from "../lib/format";
import type { UpdateFlow } from "../hooks/useUpdateFlow";
import type { Bootstrap } from "../types";
import { Badge, Button, Row, Section, Toggle } from "./ui";

function architectureLabel(arch: string): string {
  if (arch === "aarch64") return "ARM64";
  if (arch === "x86_64") return "x64";
  return arch;
}

export function UpdatePanel({
  flow,
  autoCheck,
  onAutoCheckChange,
  bootstrap,
}: {
  flow: UpdateFlow;
  autoCheck: boolean;
  onAutoCheckChange: (enabled: boolean) => void;
  bootstrap: Bootstrap;
}) {
  const { t } = useI18n();
  const status = flow.status;
  const verified = status?.state === "ready";
  const available = status?.state === "available" || verified;
  const stateLabel = !status
    ? t("Not checked yet", "尚未检查")
    : verified
      ? t("Downloaded and verified", "已下载并校验")
      : status.state === "available"
        ? t("Update available", "发现新版本")
        : status.state === "current"
          ? t("You are on the latest version", "已是最新版本")
          : status.state === "error"
            ? t("Update check failed", "检查更新失败")
            : t("No update available", "暂无可用更新");
  const statusError =
    status?.message &&
    (status.state === "error" || status.state === "unavailable")
      ? status.message
      : null;

  return (
    <Section
      className="update-section"
      icon={<Sparkles size={16} />}
      title={t("Software updates", "软件更新")}
      actions={
        <Button
          variant="secondary"
          size="sm"
          icon={<RefreshCw size={14} className={flow.checking ? "spin" : ""} />}
          onClick={() => void flow.check()}
          disabled={flow.checking || flow.downloading || !bootstrap.updateFeedUrl}
        >
          {flow.checking ? t("Checking…", "检查中…") : t("Check now", "立即检查")}
        </Button>
      }
    >
      <div className="row-list">
        <Row
          leading={
            <span className="whitelist-icon">
              <Monitor size={16} />
            </span>
          }
          title={t("Current system", "当前系统")}
          subtitle={bootstrap.osVersion || bootstrap.osName}
          tags={
            <>
              <Badge>{architectureLabel(bootstrap.arch)}</Badge>
              <Badge tone="primary">Squid {bootstrap.version}</Badge>
            </>
          }
        />
      </div>

      <div className="update-meta">
        <span className="update-meta-label">
          <Rss size={13} />
          {t("Update feed", "更新源")}
        </span>
        {status && status.state !== "error" ? (
          <Badge tone={status.signed ? "success" : "neutral"}>
            <ShieldCheck size={12} />
            {status.signed
              ? t("Signed release", "已签名发布")
              : t("Unsigned feed", "未签名通道")}
          </Badge>
        ) : null}
        <code title={bootstrap.updateFeedUrl}>
          {bootstrap.updateFeedUrl || t("No feed configured", "未配置更新源")}
        </code>
      </div>

      <div className={`update-status ${available ? "is-active" : ""}`}>
        <div className="update-status-copy">
          <span className={`update-state is-${status?.state ?? "idle"}`}>
            {stateLabel}
          </span>
          {available && status ? (
            <span className="update-version-line">
              <strong>Squid {status.currentVersion}</strong>
              <span aria-hidden="true">→</span>
              <b>{status.availableVersion}</b>
            </span>
          ) : null}
        </div>
        {available && status?.date ? <time>{status.date}</time> : null}
      </div>

      {status?.notes ? <p className="update-notes">{status.notes}</p> : null}

      {available && status?.fileName ? (
        <div className="update-artifact">
          <PackageOpen size={14} />
          <span className="update-artifact-name" title={status.fileName}>
            {status.fileName}
          </span>
          <span className="update-artifact-size">{formatBytes(status.size)}</span>
        </div>
      ) : null}

      {flow.percent !== null ? (
        <div className="update-progress">
          <div className="update-progress-head">
            <span>
              {flow.progress?.state === "verifying"
                ? t("Verifying download…", "正在校验下载…")
                : t("Downloading update…", "正在下载更新…")}
            </span>
            <b>{flow.percent}%</b>
          </div>
          <div
            className="progress-track"
            role="progressbar"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={flow.percent}
          >
            <span style={{ width: `${flow.percent}%` }} />
          </div>
          <small>
            {flow.progress
              ? `${formatBytes(flow.progress.downloaded)} / ${formatBytes(
                  flow.progress.total,
                )}`
              : ""}
          </small>
        </div>
      ) : null}

      {status?.sha256 ? (
        <div className="update-hash" title={status.sha256}>
          <ShieldCheck size={13} />
          <span>SHA256 {verified ? status.sha256 : `${status.sha256.slice(0, 16)}…`}</span>
        </div>
      ) : null}

      {verified ? (
        <div className="update-message is-success" role="status">
          {t(
            "Installer verified against the release manifest.",
            "安装包已按发布清单完成校验。",
          )}
        </div>
      ) : null}

      {statusError ? (
        <div className="update-message is-error" role="alert">
          {statusError}
        </div>
      ) : null}
      {flow.installError ? (
        <div className="update-message is-error" role="alert">
          {flow.installError}
        </div>
      ) : null}

      <div className="update-actions">
        {available && !verified ? (
          <Button
            variant="primary"
            icon={
              flow.downloading ? (
                <LoaderCircle size={15} className="spin" />
              ) : (
                <Download size={15} />
              )
            }
            onClick={() => void flow.download()}
            disabled={flow.downloading}
          >
            {flow.downloading
              ? t("Downloading…", "下载中…")
              : t("Download and verify", "下载并校验")}
          </Button>
        ) : null}
        {verified ? (
          <Button
            variant="primary"
            icon={
              flow.installing ? (
                <LoaderCircle size={15} className="spin" />
              ) : (
                <Check size={15} />
              )
            }
            onClick={() => void flow.install()}
            disabled={flow.installing}
          >
            {flow.installing
              ? t("Restarting…", "正在重启…")
              : t("Install and restart", "安装并重启")}
          </Button>
        ) : null}
        {verified && !flow.installing ? (
          <Button
            variant="secondary"
            className="update-cancel"
            icon={<X size={14} />}
            onClick={() => void flow.clear()}
          >
            {t("Discard", "放弃")}
          </Button>
        ) : null}
      </div>

      <div className="row-list">
        <Row
          title={t("Check for updates daily", "每天自动检查更新")}
          subtitle={t(
            "At most once a day, when Squid starts.",
            "每天最多一次，在启动时进行。",
          )}
          trailing={
            <Toggle
              checked={autoCheck}
              onChange={onAutoCheckChange}
              label={t("Check for updates automatically", "自动检查更新")}
            />
          }
        />
      </div>
    </Section>
  );
}
