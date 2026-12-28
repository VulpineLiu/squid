import { useCallback, useMemo, useRef, useState } from "react";
import { api, subscribeJobProgress } from "../lib/api";
import { isCancelled, messageFrom } from "../lib/format";
import type {
  Category,
  CleanupItem,
  DeleteMode,
  DeleteResult,
  JobProgress,
  ScanResult,
} from "../types";

function jobId(): string {
  return crypto.randomUUID?.() ?? `${Date.now()}-${Math.random().toString(36).slice(2)}`;
}

export type ScanKind = "cleanup" | "purge";

/** Seed the checkbox state of a fresh result: unlocked items the policy
 * keeps win; without a policy the rule metadata (`item.selected`) speaks. */
export function seedSelection(
  items: CleanupItem[],
  defaultFor?: (item: CleanupItem) => boolean,
): Set<number> {
  const picked = new Set<number>();
  items.forEach((item, index) => {
    if (item.lock) return;
    if (defaultFor ? defaultFor(item) : item.selected) picked.add(index);
  });
  return picked;
}

export interface ScanWorkspace {
  kind: ScanKind;
  result: ScanResult | null;
  selected: Set<number>;
  progress: JobProgress | null;
  /** Live measurement counters streamed during a scan (A①). */
  stats: { files: number; bytes: number } | null;
  /** Per-category totals streamed in as each bucket finishes (A②). */
  buckets: Partial<Record<Category, { total: number; count: number }>>;
  scanning: boolean;
  deleting: boolean;
  error: string | null;
  summary: DeleteResult | null;
  currentJob: string | null;
  selectedTotal: number;
  selectedCount: number;
  runScan: (options?: {
    force?: boolean;
    minAgeDays?: number | null;
    roots?: string[];
  }) => Promise<boolean>;
  cancel: () => Promise<void>;
  toggleItem: (index: number) => void;
  toggleCategory: (category: Category) => void;
  setCategorySelection: (category: Category, on: boolean) => void;
  setIndexes: (indexes: number[], on: boolean) => void;
  deselect: (indexes: number[]) => void;
  selectAll: () => void;
  clearSelection: () => void;
  clean: (mode: DeleteMode, indexes?: number[]) => Promise<DeleteResult | null>;
  clearError: () => void;
  reset: () => void;
}

export function useScanWorkspace(
  kind: ScanKind,
  /** Overrides the rule metadata's per-item default when a scan lands
   * (空间清理 uses this to pre-check every daily group and leave opt-in
   * groups untouched). Read through a ref, so a fresh closure per render is
   * fine without restarting the hook. */
  selectionPolicy?: (item: CleanupItem) => boolean,
): ScanWorkspace {
  const policyRef = useRef(selectionPolicy);
  policyRef.current = selectionPolicy;
  const [result, setResult] = useState<ScanResult | null>(null);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [progress, setProgress] = useState<JobProgress | null>(null);
  const [stats, setStats] = useState<{ files: number; bytes: number } | null>(null);
  const [buckets, setBuckets] = useState<
    Partial<Record<Category, { total: number; count: number }>>
  >({});
  const [scanning, setScanning] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [summary, setSummary] = useState<DeleteResult | null>(null);
  const [currentJob, setCurrentJob] = useState<string | null>(null);
  const activeJob = useRef<string | null>(null);
  const cancelRequested = useRef(false);

  const runScan = useCallback(
    async (options?: {
      force?: boolean;
      minAgeDays?: number | null;
      roots?: string[];
    }) => {
      if (scanning || deleting) return false;
      const id = jobId();
      activeJob.current = id;
      cancelRequested.current = false;
      setCurrentJob(id);
      setScanning(true);
      setError(null);
      setSummary(null);
      setProgress(null);
      setStats(null);
      setBuckets({});
      // Streamed side-band (A①②): `metered` carries running counters (kept
      // out of `progress`, whose done/total mean "units done / units total"),
      // `bucket` one finished category at a time (detail = "cat:count:total").
      const stop = await subscribeJobProgress(id, (event) => {
        if (event.event === "metered" && event.done !== null && event.total !== null) {
          setStats({ files: event.done, bytes: event.total });
          return;
        }
        setProgress(event);
        if (event.event === "bucket" && event.detail) {
          const [category, count, total] = event.detail.split(":");
          setBuckets((current) => ({
            ...current,
            [category as Category]: {
              count: Number(count) || 0,
              total: Number(total) || 0,
            },
          }));
        }
      });
      try {
        const next =
          kind === "cleanup"
            ? await api.cleanupScan(id, [], options?.minAgeDays ?? null, false)
            : await api.purgeScan(
                id,
                options?.roots ?? [],
                options?.minAgeDays ?? null,
                options?.force ?? false,
              );
        if (cancelRequested.current || activeJob.current !== id) return false;
        setResult(next);
        setSelected(seedSelection(next.items, policyRef.current));
        return true;
      } catch (reason) {
        if (!isCancelled(reason)) setError(messageFrom(reason));
        return false;
      } finally {
        stop();
        if (activeJob.current === id) {
          setScanning(false);
          setProgress(null);
          setStats(null);
          setCurrentJob(null);
        }
      }
    },
    [deleting, kind, scanning],
  );

  const cancel = useCallback(async () => {
    if (!activeJob.current) return;
    cancelRequested.current = true;
    await api.cancelJob(activeJob.current).catch(() => false);
  }, []);

  const toggleItem = useCallback((index: number) => {
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(index)) next.delete(index);
      else next.add(index);
      return next;
    });
  }, []);

  const toggleCategory = useCallback(
    (category: Category) => {
      if (!result) return;
      const indexes = result.items
        .map((item, index) => ({ item, index }))
        .filter(({ item }) => item.category === category && !item.lock)
        .map(({ index }) => index);
      setSelected((current) => {
        const next = new Set(current);
        const allSelected = indexes.length > 0 && indexes.every((index) => next.has(index));
        for (const index of indexes) {
          if (allSelected) next.delete(index);
          else next.add(index);
        }
        return next;
      });
    },
    [result],
  );

  const selectAll = useCallback(() => {
    if (!result) return;
    setSelected((current) => {
      const all = result.items
        .map((item, index) => ({ item, index }))
        .filter(({ item }) => !item.lock)
        .map(({ index }) => index);
      if (all.length > 0 && all.every((index) => current.has(index))) return new Set();
      return new Set(all);
    });
  }, [result]);

  const clearSelection = useCallback(() => setSelected(new Set()), []);

  // Deterministic category state: the 空间清理 page uses this to leave the
  // optional groups (升级安装包 / 项目产物 / 开发文件) unchecked after a
  // scan, wherever the rule defaults happened to point.
  const setCategorySelection = useCallback(
    (category: Category, on: boolean) => {
      if (!result) return;
      const indexes = result.items
        .map((item, index) => ({ item, index }))
        .filter(({ item }) => item.category === category && !item.lock)
        .map(({ index }) => index);
      if (indexes.length === 0) return;
      setSelected((current) => {
        const next = new Set(current);
        for (const index of indexes) {
          if (on) next.add(index);
          else next.delete(index);
        }
        return next;
      });
    },
    [result],
  );

  // Bulk tick/un-tick an explicit index set — the 空间清理 accordion uses
  // this for whole 清理点 (rule clusters), which the category helpers
  // cannot express because a cluster is smaller than a category.
  const setIndexes = useCallback((indexes: number[], on: boolean) => {
    if (indexes.length === 0) return;
    setSelected((current) => {
      const next = new Set(current);
      for (const index of indexes) {
        if (on) next.add(index);
        else next.delete(index);
      }
      return next;
    });
  }, []);

  const deselect = useCallback((indexes: number[]) => {
    if (indexes.length === 0) return;
    const drop = new Set(indexes);
    setSelected((current) => {
      const next = new Set(current);
      for (const index of drop) next.delete(index);
      return next;
    });
  }, []);

  const selectedTotal = useMemo(() => {
    if (!result) return 0;
    let total = 0;
    for (const index of selected) total += result.items[index]?.onDisk ?? 0;
    return total;
  }, [result, selected]);

  const selectedCount = selected.size;

  const clean = useCallback(
    async (mode: DeleteMode, indexes?: number[]) => {
      if (!result || deleting) return null;
      const targets = indexes ?? [...selected];
      if (targets.length === 0) return null;
      const id = jobId();
      activeJob.current = id;
      setCurrentJob(id);
      setDeleting(true);
      setError(null);
      setProgress(null);
      const stop = await subscribeJobProgress(id, setProgress);
      try {
        const next =
          kind === "cleanup"
            ? await api.cleanupDelete(id, result.scanId, targets, mode)
            : await api.purgeDelete(id, result.scanId, targets, mode);
        if (activeJob.current !== id) return null;
        setResult(null);
        setSelected(new Set());
        setSummary(next);
        return next;
      } catch (reason) {
        if (!isCancelled(reason)) setError(messageFrom(reason));
        return null;
      } finally {
        stop();
        if (activeJob.current === id) {
          setDeleting(false);
          setProgress(null);
          setCurrentJob(null);
        }
      }
    },
    [deleting, kind, result, selected],
  );

  const reset = useCallback(() => {
    setResult(null);
    setSelected(new Set());
    setSummary(null);
    setError(null);
    setProgress(null);
  }, []);

  return {
    kind,
    result,
    selected,
    progress,
    stats,
    buckets,
    scanning,
    deleting,
    error,
    summary,
    currentJob,
    selectedTotal,
    selectedCount,
    runScan,
    cancel,
    toggleItem,
    toggleCategory,
    setCategorySelection,
    setIndexes,
    deselect,
    selectAll,
    clearSelection,
    clean,
    clearError: () => setError(null),
    reset,
  };
}
