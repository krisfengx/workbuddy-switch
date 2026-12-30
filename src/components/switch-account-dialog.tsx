import { useEffect, useLayoutEffect, useState } from "react";
import { CircleAlert, ExternalLink, Loader2 } from "lucide-react";
import { listen } from "@tauri-apps/api/event";
import { toast } from "sonner";

import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { DialogAutoHeight } from "@/components/ui/dialog-auto-height";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { SessionSyncSection, type SessionLinksMeta } from "@/components/session-sync-section";
import { LinksSkeleton } from "@/components/session-link-shared";
import { SessionTreeList } from "@/components/session-tree";
import * as api from "@/lib/api";
import { displayName } from "@/lib/account-display";
import { accountVariant, variantAppName, variantLabel } from "@/lib/variant";
import { useAccountsStore } from "@/stores/accounts";
import type {
  AccountMeta,
  Session,
  SessionLinkPreviewGroup,
  SessionSyncSelection,
  TemporaryFileInfo,
  WbVariant,
} from "@/lib/types";

interface Props {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** 目标账号 */
  account: AccountMeta | null;
  /** 打开时默认展示的 tab；缺省「关联会话」。跨版本切号入口传「复制会话」更直接。 */
  initialTab?: "links" | "copy";
  /** 从「跨版本切号」入口带入的会话来源账号 id（优先于自动探测） */
  forcedSourceAccountId?: string | null;
  /** 切换完成后刷新列表 */
  onDone?: () => void;
}

/** 切号弹窗可选的来源账号（两档当前登录账号，排除目标账号本身）。 */
type SourceOption = {
  variant: WbVariant;
  uid: string;
  accountId: string | null;
  name: string;
  running: boolean;
  foreground: boolean;
};

/** 设计稿的 tab 样式：下划线指示 + 可选计数徽标。 */
const TAB_TRIGGER_CLASS =
  "-mb-px h-9 flex-none rounded-none border-b-2 border-transparent px-0.5 pb-2 text-sm font-medium text-muted-foreground hover:text-foreground data-[state=active]:border-primary data-[state=active]:bg-transparent data-[state=active]:text-foreground data-[state=active]:shadow-none";

/** tab 计数徽标：0 时不显示，避免出现空的「0」。 */
function tabCount(count: number) {
  return count > 0 ? (
    <span className="ml-1 text-xs text-muted-foreground tabular-nums">{count}</span>
  ) : null;
}

/**
 * 会话列表区最小高度：加载态、空态与列表共用同一下沿。
 *
 * 弹窗垂直居中，内容高度一变弹窗就上下撑开；
 * 打开时先渲染加载态、会话数据到达后换成列表，两端高度差越大跳得越明显。
 * 与「关联会话」tab 的下沿取同一数值，两个 tab 打开时的高度表现保持一致。
 */
const LIST_MIN_H = "min-h-[min(7.5rem,26vh)]";

/** 临时备份残留的可读描述：优先标题，其次会话 id，最后操作 id。 */
function describeTemporaryFile(item: TemporaryFileInfo): string {
  const label = item.title || item.sessionId || item.operationId;
  return `${label}：${item.reason}`;
}

/** 同一操作只保留一条：复制 / 同步 / 恢复三个报告可能重复上报同一残留。 */
function dedupeTemporaryFiles(items: TemporaryFileInfo[]): TemporaryFileInfo[] {
  const seen = new Map<string, TemporaryFileInfo>();
  for (const item of items) {
    const key = `${item.operationId}:${item.state}`;
    const existing = seen.get(key);
    if (!existing || (existing.state === "cleanupPending" && item.state === "needsRecovery")) {
      seen.set(key, item);
    }
  }
  return [...seen.values()];
}

/** 切换账号弹窗：可勾选当前账号的会话复制到目标账号（路径 B）。 */
export function SwitchAccountDialog({
  open,
  onOpenChange,
  account,
  initialTab,
  forcedSourceAccountId,
  onDone,
}: Props) {
  const [sessions, setSessions] = useState<Session[]>([]);
  const [loadingSessions, setLoadingSessions] = useState(false);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  /** 展开的节点：任务 / 空间 / 文件夹。默认全部收起。 */
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [currentUid, setCurrentUid] = useState<string | null>(null);
  const [progress, setProgress] = useState("");
  /** 会话同步：勾选结果（默认值来自后端 defaultChecked）与预览组（结果反馈回显用）。 */
  const [syncSelections, setSyncSelections] = useState<SessionSyncSelection[]>([]);
  const [syncGroups, setSyncGroups] = useState<SessionLinkPreviewGroup[]>([]);
  /** 当前 tab：默认关联会话；该 tab 不可用时回落到复制会话。 */
  const [tab, setTab] = useState<"links" | "copy">("links");
  /** 关联会话区块上报的状态：tab 徽标与常驻提示用。 */
  const [linksMeta, setLinksMeta] = useState<SessionLinksMeta | null>(null);
  const [hotSwitch, setHotSwitch] = useState(true);
  const [spaceFolders, setSpaceFolders] = useState<string[]>([]);
  const [selectedSpaces, setSelectedSpaces] = useState<Set<string>>(new Set());
  /** 复制/同步来源档位：同档切号=目标档；跨档切号=另一档当前登录账号；null=加载中。 */
  const [sourceVariant, setSourceVariant] = useState<WbVariant | null>(null);
  /** 来源账号在账号库中的 id（跨档复制/同步必须显式传给后端）。 */
  const [sourceAccountId, setSourceAccountId] = useState<string | null>(null);
  /** 来源账号展示名（跨档提示文案用）。 */
  const [sourceLabel, setSourceLabel] = useState("");
  /** 可选的来源账号（两档当前登录账号 + 入口带入的来源账号）；可手动切换。 */
  const [sourceOptions, setSourceOptions] = useState<SourceOption[]>([]);
  /** 两档当前登录 uid（用于判断来源账号是否就是当前登录账号，决定读取方式）。 */
  const [currentUidByVariant, setCurrentUidByVariant] = useState<Record<WbVariant, string | null>>({
    cn: null,
    ai: null,
  });

  const variant = accountVariant(account);
  const accountId = account?.id;
  const crossVariant = sourceVariant !== null && sourceVariant !== variant;

  // 监听后端切换进度：桌面端走 Tauri 事件，webui 走 HTTP 轮询
  useEffect(() => {
    if (api.isWebui()) {
      const timer = setInterval(() => {
        void api.switchProgress().then((p) => {
          if (p.progress) setProgress(p.progress);
        });
      }, 600);
      return () => clearInterval(timer);
    }
    let unlisten: (() => void) | undefined;
    listen<{ message: string }>("switch-progress", (e) => {
      setProgress(e.payload.message);
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
    };
  }, []);

  /** 切换到指定来源账号：按账号身份读取其会话（不依赖当前登录态）并清空旧勾选。 */
  async function applySource(
    option: SourceOption,
    uidByVariant: Record<WbVariant, string | null>,
    isCancelled?: () => boolean,
  ) {
    const isCurrentLogin = uidByVariant[option.variant] === option.uid;
    let sessions: Session[] = [];
    let spaceFolders: string[] = [];
    if (isCurrentLogin) {
      const list = await api.listSessions(option.variant);
      sessions = list.sessions;
      spaceFolders = list.spaceFolders ?? [];
    } else if (option.accountId) {
      // 非当前登录的账号：按账号 uid 直接读取其档位数据根，实现会话跨版本 / 跨账号互通。
      const list = await api.listAccountSessions(option.accountId, "workbuddy");
      sessions = list.sessions.map((item) => ({ ...item, cwd: item.cwd ?? "" })) as Session[];
    }
    if (isCancelled?.()) return;
    const cross = option.variant !== variant;
    setSourceVariant(option.variant);
    setSourceAccountId(option.accountId);
    setSourceLabel(option.name);
    setCurrentUid(option.uid);
    setSessions(sessions);
    // 有空间分组的当前登录账号来源（含跨版本）：保留「暂无任务」空分组并允许勾选复制；
    // 非当前登录账号来源没有空间分组列表接口，只能展示会话。
    setSpaceFolders(isCurrentLogin ? spaceFolders : []);
    setSelected(new Set());
    setSelectedSpaces(new Set());
    setExpanded(new Set());
    setSyncSelections([]);
    setSyncGroups([]);
    setLinksMeta(null);
    // 跨版本切号默认走重启模式：需要关闭并启动目标档客户端，热切换只写登录态文件
    // 不会启动另一档客户端，容易让用户以为没有切换成功。用户仍可手动打开热切换。
    setHotSwitch(!cross);
  }

  /** 用户手动切换来源账号。 */
  async function switchSource(option: SourceOption) {
    if (busy || loadingSessions) return;
    if (option.variant === sourceVariant && option.uid === currentUid) return;
    setLoadingSessions(true);
    setError("");
    try {
      await applySource(option, currentUidByVariant);
    } catch (e) {
      setError(api.asError(e));
    } finally {
      setLoadingSessions(false);
    }
  }

  // 立即打开弹框；首次绘制前重置旧内容，两个 tab 各自加载数据。
  useLayoutEffect(() => {
    if (!open || !accountId) return;
    let cancelled = false;
    setSelected(new Set());
    setSelectedSpaces(new Set());
    setExpanded(new Set());
    setPermCheck(null);
    setError("");
    setSessions([]);
    setSpaceFolders([]);
    setCurrentUid(null);
    setSourceVariant(null);
    setSourceAccountId(null);
    setSourceLabel("");
    setSourceOptions([]);
    setSyncSelections([]);
    setSyncGroups([]);
    setLinksMeta(null);
    setTab(initialTab ?? "links");
    setHotSwitch(true);
    setLoadingSessions(true);
    const otherVariant: WbVariant = variant === "ai" ? "cn" : "ai";
    void (async () => {
      try {
        // 来源选择：列出两档当前登录账号（以及入口带入的来源账号），排除目标账号本身。
        // 默认优先入口带入的来源；其次「前台 / 最靠前 WorkBuddy 窗口」所在档位；
        // 再次正在运行的档位（同档切号优先目标档）；最后任一有登录态的档位。
        const [targetStatus, otherStatus] = await Promise.all([
          api.getStatus(variant).catch(() => null),
          api.getStatus(otherVariant).catch(() => null),
        ]);
        if (cancelled) return;
        const uidByVariant: Record<WbVariant, string | null> =
          variant === "cn"
            ? {
                cn: targetStatus?.current?.uid ?? null,
                ai: otherStatus?.current?.uid ?? null,
              }
            : {
                cn: otherStatus?.current?.uid ?? null,
                ai: targetStatus?.current?.uid ?? null,
              };
        setCurrentUidByVariant(uidByVariant);
        const stored = useAccountsStore.getState().accounts;
        const accounts = stored.length > 0 ? stored : (await api.getAccounts()).accounts;
        if (cancelled) return;
        const options: SourceOption[] = [];
        for (const [optionVariant, status] of [
          [variant, targetStatus],
          [otherVariant, otherStatus],
        ] as const) {
          const uid = status?.current?.uid ?? null;
          if (!uid || uid === (account?.uid ?? null)) continue;
          const matched = accounts.find((item) => item.uid === uid) ?? null;
          options.push({
            variant: optionVariant,
            uid,
            accountId: matched?.id ?? null,
            name: matched ? displayName(matched) : uid,
            running: Boolean(status?.running),
            foreground: Boolean(status?.foreground),
          });
        }
        // 跨版本切号入口指定的来源账号：即使它不是当前登录账号也加入可选项。
        const forced = forcedSourceAccountId
          ? (accounts.find((item) => item.id === forcedSourceAccountId) ?? null)
          : null;
        if (forced?.uid && forced.uid !== (account?.uid ?? null)) {
          const forcedVariant = accountVariant(forced);
          if (!options.some((o) => o.uid === forced.uid && o.variant === forcedVariant)) {
            const status = forcedVariant === variant ? targetStatus : otherStatus;
            options.push({
              variant: forcedVariant,
              uid: forced.uid,
              accountId: forced.id,
              name: displayName(forced),
              running: Boolean(status?.running),
              foreground: Boolean(status?.foreground),
            });
          }
        }
        setSourceOptions(options);
        const chosen =
          (forcedSourceAccountId
            ? options.find((option) => option.accountId === forcedSourceAccountId)
            : null) ??
          options.find((option) => option.foreground) ??
          options.find((option) => option.running && option.variant === variant) ??
          options.find((option) => option.running) ??
          options.find((option) => option.variant === variant) ??
          options[0] ??
          null;
        if (!chosen) {
          setSourceVariant(variant);
          setSourceAccountId(null);
          setSourceLabel("");
          setCurrentUid(null);
          setSessions([]);
          setSpaceFolders([]);
          return;
        }
        await applySource(chosen, uidByVariant, () => cancelled);
      } catch (e) {
        if (!cancelled) setError(api.asError(e));
      } finally {
        if (!cancelled) setLoadingSessions(false);
      }
    })();
    // 关闭时只取消回写，保留内容到退出动画结束。
    return () => { cancelled = true; };
  }, [open, accountId, variant, account?.uid, initialTab, forcedSourceAccountId]);

  function toggleSession(id: string) {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  function toggleFolder(ids: string[]) {
    setSelected((prev) => {
      const next = new Set(prev);
      const allOn = ids.length > 0 && ids.every((id) => next.has(id));
      if (allOn) ids.forEach((id) => next.delete(id));
      else ids.forEach((id) => next.add(id));
      return next;
    });
  }

  function toggleExpanded(key: string) {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }

  function toggleEmptySpace(key: string) {
    setSelectedSpaces((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }

  function setEmptySpaces(keys: string[], checked: boolean) {
    setSelectedSpaces((prev) => {
      const next = new Set(prev);
      for (const key of keys) {
        if (checked) next.add(key);
        else next.delete(key);
      }
      return next;
    });
  }

  async function doSwitch() {
    if (!account) return;
    const requestedCopy = selected.size > 0;
    const requestedSync = syncSelections.length > 0;
    // 复制/同步把来源账号 id 传给后端（走 copy_sessions_cross / sync_sessions_cross，
    // 源档只读、目标档写入，同档 / 跨档均支持）；登录态仍按目标账号自身档位写入。
    // 来源账号不在账号库里时无法执行，提前给出可读错误。
    if ((requestedCopy || requestedSync) && !sourceAccountId) {
      setError("会话来源账号不在账号库中，无法复制或同步；请先在账号页导入该账号");
      return;
    }
    setBusy(true);
    setProgress("正在切换账号…");
    setError("");
    const useHotSwitch =
      hotSwitch && selected.size === 0 && requestedSync === false && selectedSpaces.size === 0;
    try {
      const res = await api.switchAccount({
        accountId: account.id,
        restart: !useHotSwitch,
        copySessionIds: !useHotSwitch && requestedCopy ? [...selected] : undefined,
        // 勾选绑定预览凭据；执行前后端会重新校验，版本变化则跳过该项。
        syncSelections: !useHotSwitch && requestedSync ? syncSelections : undefined,
        copySpaceFolders:
          !useHotSwitch && selectedSpaces.size > 0 ? [...selectedSpaces] : undefined,
        copySourceAccountId:
          !useHotSwitch && (requestedCopy || requestedSync) && sourceAccountId
            ? sourceAccountId
            : undefined,
      });
      const nickname = displayName(account);
      const parts: string[] = [];
      const copyReport = res.sessionCopy;
      const copiedCount = copyReport?.copied?.length ?? 0;
      const linkedCount = copyReport?.alreadyLinked?.length ?? 0;
      const copyErrors = copyReport?.errors ?? [];
      if (copiedCount > 0) parts.push(`已复制 ${copiedCount} 个会话`);
      if (linkedCount > 0) parts.push(`已关联 ${linkedCount} 个之前复制过的会话`);
      const spaceReport = res.spaceCopy;
      const spaceCopied = spaceReport?.copied?.length ?? 0;
      const spaceExisting = spaceReport?.alreadyPresent?.length ?? 0;
      if (spaceCopied > 0) parts.push(`已新建空间分组 ${spaceCopied} 个`);
      if (spaceExisting > 0) parts.push(`${spaceExisting} 个空间分组已存在`);
      if (spaceReport?.errors && spaceReport.errors.length > 0) {
        toast.warning("部分空间未复制", { description: spaceReport.errors.join("；") });
      }
      if (copyErrors.length > 0) parts.push(`会话复制失败 ${copyErrors.length} 个`);
      const syncReport = res.sessionSync;
      const syncedItems = syncReport?.synced ?? [];
      const skippedItems = syncReport?.skipped ?? [];
      const syncErrors = syncReport?.errors ?? [];
      if (syncedItems.length > 0) parts.push(`已同步 ${syncedItems.length} 个会话`);
      if (skippedItems.length > 0) parts.push(`跳过 ${skippedItems.length} 个会话`);
      if (syncErrors.length > 0) parts.push(`会话同步失败 ${syncErrors.length} 个`);
      if (res.backup) parts.push(`备份: ${res.backup}`);
      // 成功清理：临时备份已回收，不再展示可还原路径；待清理项单独提示，不写进成功文案。
      const defaultDesc =
        res.restarted === false
          ? `已写入「${nickname}」登录态（未重启客户端，热切换生效）；如窗口未自动刷新，请手动重启一次 WorkBuddy。`
          : `${variantAppName(accountVariant(account))} 已重启为目标账号。`;
      toast.success(`已切换至「${nickname}」`, {
        description: parts.length ? parts.join("；") : defaultDesc,
      });
      // 复制失败或被后端跳过时必须显式提示，不能静默当成成功。
      if (copyReport?.error) {
        toast.error("会话复制未执行", { description: copyReport.error });
      } else if (copyErrors.length > 0) {
        // 失败提示必须带会话标识（能取标题时优先标题），不是只有原因。
        const sessionLabel = (id: string) =>
          sessions.find((item) => item.id === id)?.title || id;
        toast.error("部分会话未复制", {
          description: copyErrors
            .map((item) => `${sessionLabel(item.id)}：${item.error}`)
            .join("；"),
        });
      } else if (requestedCopy && !copyReport) {
        toast.warning("会话未复制", {
          description: "没有收到复制结果：当前版本可能不支持复制会话；账号已切换，但会话没有复制。",
        });
      }
      // 同步结果：成功、跳过、失败与恢复信息都要能看到，不能只显示成功数。
      const groupLabel = (groupId: string) =>
        syncGroups.find((group) => group.groupId === groupId)?.title || groupId;
      // 失败与跳过合并成一条提示：两者可能同时出现，不能只报其中一类。
      const syncIssues = [
        ...syncErrors.map(
          (item) => `${item.groupId ? groupLabel(item.groupId) : "全部会话"}：${item.error}`,
        ),
        // 预览过期/前置条件变化一律跳过并给出原因，绝不显示成已同步。
        ...skippedItems.map((item) => `${groupLabel(item.groupId)}：${item.message}`),
      ];
      if (syncIssues.length > 0) {
        if (syncErrors.length > 0) {
          toast.error("部分会话没有同步（失败或已跳过）", { description: syncIssues.join("；") });
        } else {
          toast.warning("有会话没有同步（已跳过）", { description: syncIssues.join("；") });
        }
      } else if (requestedSync && !syncReport) {
        toast.warning("会话同步未执行", {
          description: "没有收到同步结果：当前版本可能不支持同步会话，或本次切换没有重启应用。",
        });
      }
      if (syncReport?.needsRecovery) {
        toast.error("有会话同步没有完成", {
          description: "已保留操作记录与备份，下次切换会先恢复；恢复完成前不会再改动目标账号的内容。",
        });
      }
      // 未完成的会话写入：可重试项只提示，阻断项由后端直接返回错误。
      const recoveryIssues = res.sessionRecovery?.needsRecovery ?? [];
      if (recoveryIssues.length > 0) {
        toast.error("有会话操作没有完成", {
          description: recoveryIssues.map((issue) => issue.reason).join("；"),
        });
      }
      // 临时备份残留：待清理说明重试入口；待恢复说明必须保留材料并给出下一步。
      const temporaryFiles = dedupeTemporaryFiles([
        ...(copyReport?.temporaryFiles ?? []),
        ...(syncReport?.temporaryFiles ?? []),
        ...(res.sessionRecovery?.temporaryFiles ?? []),
      ]);
      const pendingFiles = temporaryFiles.filter((item) => item.state === "cleanupPending");
      const recoveryFiles = temporaryFiles.filter((item) => item.state === "needsRecovery");
      // 报告级 temporaryFiles 是权威来源；仅当旧后端没给该字段时，才回退到成功项上的 pending。
      const pendingCleanupReasons: string[] = [];
      if (temporaryFiles.length === 0) {
        for (const item of copyReport?.copied ?? []) {
          if (item.cleanupState === "pending") {
            pendingCleanupReasons.push(item.cleanupError ?? "临时文件待清理");
          }
        }
        for (const item of syncedItems) {
          if (item.cleanupState === "pending") {
            pendingCleanupReasons.push(item.cleanupError ?? "临时文件待清理");
          }
        }
      }
      if (pendingCleanupReasons.length > 0 || pendingFiles.length > 0) {
        const details = [...pendingCleanupReasons, ...pendingFiles.map(describeTemporaryFile)];
        toast.warning("会话已完成，部分临时文件待清理", {
          description: `${details.join("；")}。下次切号时会自动重试清理。`,
        });
      }
      if (recoveryFiles.length > 0) {
        toast.error("有临时备份需要确认", {
          description: `${recoveryFiles.map(describeTemporaryFile).join("；")}。已保留现场，请按提示处理后重试。`,
        });
      }
      onOpenChange(false);
      onDone?.();
    } catch (e) {
      setError(api.asError(e));
    } finally {
      setBusy(false);
      setProgress("");
    }
  }

  /** 打开系统设置授权面板（默认完全磁盘访问），供小白一键跳转。 */
  async function openPermissionSettings() {
    try {
      await api.openPermissionSettings("all_files");
    } catch (e) {
      // 打开失败时退化为提示
      setError(api.asError(e));
    }
  }

  /** 权限自检：确认完全磁盘访问是否生效（探针按目标账号档位）。 */
  const [permCheck, setPermCheck] = useState<string | null>(null);
  async function runPermissionCheck() {
    setPermCheck("检测中…");
    try {
      const res = await api.checkAuthPermission(accountVariant(account));
      setPermCheck(res.ok ? `✓ ${res.message}` : `✗ ${res.error}（${res.dir}）`);
    } catch (e) {
      setPermCheck(`✗ ${api.asError(e)}`);
    }
  }

  // 出现「无权限」错误时，自动每 2s 轮询一次授权状态；用户拖入 app 授权成功后自动恢复
  useEffect(() => {
    if (!open || !error.includes("无权限")) return;
    let cancelled = false;
    let timer: number | undefined;
    const check = async () => {
      try {
        const res = await api.checkAuthPermission(accountVariant(account));
        if (res.ok) {
          if (!cancelled) {
            setPermCheck("✓ 授权成功，可以重新切换了");
            setError("");
          }
          return;
        }
      } catch {
        /* 忽略中间态 */
      }
      if (!cancelled) timer = window.setTimeout(check, 2000);
    };
    check();
    return () => {
      cancelled = true;
      if (timer) window.clearTimeout(timer);
    };
  }, [error, open, variant]);

  const copyCount = selected.size;
  const syncCount = syncSelections.length;
  /** 覆盖项数量：底部摘要据此提示风险。 */
  const overwriteCount = syncSelections.filter((item) => item.mode === "overwrite").length;
  const linksAvailable = linksMeta?.available ?? true;
  // 「未读取到本机登录态」「与当前账号相同」只影响会话预览/关联/复制，完全不阻塞切换账号本身。
  const benignLinksError =
    linksMeta?.error?.includes("未读取到本机登录态") === true ||
    linksMeta?.error?.includes("当前账号与目标账号相同") === true;
  const targetLabel = account ? displayName(account) : "目标账号";
  const summaryParts: string[] = [];
  if (copyCount > 0) summaryParts.push(`复制 ${copyCount} 个会话`);
  if (syncCount > 0) summaryParts.push(`同步 ${syncCount} 个关联会话`);
  if (selectedSpaces.size > 0) summaryParts.push(`复制 ${selectedSpaces.size} 个空间`);
  const summaryMain =
    summaryParts.length > 0 ? `将${summaryParts.join("、")}` : "本次仅切换账号";
  const canHotSwitch =
    copyCount === 0 && syncCount === 0 && selectedSpaces.size === 0;
  const summarySub =
    overwriteCount > 0
      ? `其中 ${overwriteCount} 个会替换目标账号的完整内容`
      : canHotSwitch && hotSwitch
        ? "热切换：不重启客户端，仅写入登录态"
        : canHotSwitch && !hotSwitch
          ? "将关闭并启动目标档客户端完成切换"
          : selectedSpaces.size > 0 && copyCount === 0 && syncCount === 0
            ? `将复制 ${selectedSpaces.size} 个空间分组（不含任务）`
            : copyCount === 0 && syncCount === 0
              ? "未选择复制或同步会话"
              : copyCount === 0
                ? "未选择复制会话"
                : syncCount === 0
                  ? "未选择同步会话"
                  : null;
  const needsPermission = error.includes("无权限");
  // 复制会话只列出磁盘上有 .jsonl 正文（hasHistory）的会话；无正文的预热空壳/草稿没有可复制内容。
  const copyableSessions = sessions.filter((s) => s.hasHistory);
  // 空状态必须同时看已注册的空空间分组：没有可复制会话但注册了空间时，仍要渲染
  // SessionTreeList 显示「暂无任务」并允许勾选复制空间，不能提前落到空提示。
  const hasCopyableContent = copyableSessions.length > 0 || spaceFolders.length > 0;
  const sessionsEmpty = !loadingSessions && !hasCopyableContent;
  // 跨档时来源是另一档当前登录账号（例如当前登录的国内版账号），提示里点明是谁，
  // 避免用户误以为复制的是目标档残留登录态的会话。
  // 来源可能是当前登录账号，也可能是从跨版本入口指定的其他账号，提示里明确点名是谁。
  const sourceWho = sourceLabel
    ? `${variantLabel(sourceVariant ?? variant)}账号「${sourceLabel}」`
    : crossVariant
      ? `当前登录的${variantLabel(sourceVariant ?? variant)}账号`
      : "当前账号";
  const copyHint = loadingSessions
    ? "正在加载会话…"
    : error && sessionsEmpty
      ? "无法加载会话列表，暂不能复制"
      : sessionsEmpty
        ? currentUid
          ? `${sourceWho}暂无会话，无法复制`
          : "未检测到当前登录账号，无法列出会话"
        : copyableSessions.length === 0
          ? `${sourceWho}暂无可复制会话，可勾选下方空间分组复制到目标账号`
          : crossVariant
            ? `跨版本复制：把${sourceWho}勾选的会话复制给目标账号（复制后归属目标账号）；已经复制过的不会重复复制`
            : `把${sourceWho}勾选的会话复制给目标账号（复制后归属目标账号）；已经复制过的不会重复复制`;

  // 关联 tab 不可用（国际版能力判定不通过）时回落到复制会话，避免停在空 tab。
  useEffect(() => {
    if (!linksAvailable && tab === "links") setTab("copy");
  }, [linksAvailable, tab]);

  // 「复制会话」tab 内容：勾选即意图，提交结果由底部摘要兜底确认。
  const copyTabContent = (
    <>
      {loadingSessions ? (
        // 两行高度对齐真实提示文案（有会话时折成两行）。
        <div className="px-1">
          <Skeleton className="h-4 w-full" />
          <Skeleton className="h-4 w-3/4" />
        </div>
      ) : (
        <p
          className={
            sessionsEmpty
              ? "px-1 text-xs text-amber-700 dark:text-amber-400"
              : "px-1 text-xs text-muted-foreground"
          }
        >
          {copyHint}
        </p>
      )}
      {loadingSessions ? (
        <div
          className={`flex items-center justify-center gap-2 text-sm text-muted-foreground ${LIST_MIN_H}`}
        >
          <Loader2 className="animate-spin" /> 加载会话…
        </div>
      ) : !hasCopyableContent ? (
        <p
          className={`flex items-center justify-center px-3 text-center text-sm text-muted-foreground ${LIST_MIN_H}`}
        >
          {currentUid ? `${sourceWho}暂无可复制内容的会话` : "未检测到当前登录账号，无法列出会话"}
        </p>
      ) : (
        <SessionTreeList
          sessions={copyableSessions}
          spaceFolders={spaceFolders}
          emptySpaceSelection={{
            selected: selectedSpaces,
            onToggle: toggleEmptySpace,
            onSetSelected: setEmptySpaces,
          }}
          selected={selected}
          expanded={expanded}
          onToggleSession={toggleSession}
          onToggleGroup={toggleFolder}
          onToggleExpanded={toggleExpanded}
          className={`max-h-[min(22rem,45vh)] overflow-y-auto pr-1 ${LIST_MIN_H}`}
        />
      )}
    </>
  );

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        showCloseButton={!busy}
        className="flex max-h-[min(90vh,calc(100vh-2rem))] min-w-0 flex-col gap-0 overflow-hidden p-0"
      >
        <DialogAutoHeight>
        <div className="flex max-h-[calc(min(90vh,100vh-2rem)-2px)] min-w-0 flex-col gap-4 p-6">
        <DialogHeader className="shrink-0">
          <DialogTitle>切换到「{account ? displayName(account) : "该账号"}」</DialogTitle>
          <DialogDescription>切换时将重启 {variantAppName(accountVariant(account))}。</DialogDescription>
        </DialogHeader>

        {busy && (
          <div className="absolute inset-0 z-50 flex flex-col items-center justify-center gap-3 rounded-lg bg-background/85 backdrop-blur-sm">
            <Loader2 className="size-8 animate-spin text-primary" />
            <p className="text-sm font-medium">{progress || "正在切换账号…"}</p>
            <p className="max-w-xs text-center text-xs text-muted-foreground">
              正在处理中，请勿关闭窗口
            </p>
          </div>
        )}

        {/* min-h-0：矮窗口下压缩本区而不是裁切页脚。列表按自身 max-h 滚动；矮窗口或权限大卡时 tab 内容区可滚，避免裁切。仅当常驻提示超过剩余空间时本层滚动。 */}
        <div className="flex min-h-0 flex-col gap-3 overflow-x-hidden overflow-y-auto">
          {/* 常驻提示区：切换错误 / 权限 / 关联检查失败不随 tab 切换隐藏。 */}
          {error && (
            <Alert variant={needsPermission ? "warning" : "destructive"} className="min-w-0 shrink-0 break-all">
              <AlertDescription className="min-w-0 break-all">
                <div className="min-w-0 break-all">{error}</div>
                {needsPermission && (
                  <div className="mt-2 space-y-2">
                    <div className="rounded-md border bg-muted/60 p-3 text-xs text-muted-foreground">
                      <p className="mb-1 font-medium text-foreground">如何授权（只需 3 步）：</p>
                      <ol className="list-decimal space-y-1 pl-4">
                        <li>点击下方「打开完全磁盘访问」</li>
                        <li>
                          把 <b>workbuddy-switch.app</b> 从 Finder 拖进面板列表（即使没提示框也直接拖），
                          打开它的开关
                        </li>
                        <li>授权后这里会自动检测到，无需其他操作</li>
                      </ol>
                    </div>
                    <div className="flex flex-wrap gap-2">
                      <Button variant="outline" size="sm" onClick={openPermissionSettings}>
                        <ExternalLink />
                        打开完全磁盘访问
                      </Button>
                      <Button
                        variant="outline"
                        size="sm"
                        onClick={() => void api.revealAppInFinder()}
                      >
                        在 Finder 中显示
                      </Button>
                      <Button variant="secondary" size="sm" onClick={runPermissionCheck}>
                        立即检测
                      </Button>
                    </div>
                  </div>
                )}
                {permCheck && <div className="mt-2 text-xs">{permCheck}</div>}
              </AlertDescription>
            </Alert>
          )}
          {linksMeta?.error && benignLinksError && (
            <Alert variant="warning" className="min-w-0 shrink-0">
              <CircleAlert />
              <AlertTitle>本次仅切换账号登录态（不复制/同步会话）</AlertTitle>
              <AlertDescription className="min-w-0 space-y-1 text-xs leading-5">
                <p>
                  {linksMeta.error?.includes("未读取到本机登录态")
                    ? `「${targetLabel}」在账号库里是有效的（积分正常查询），但官方 WorkBuddy 客户端本地目前没有登录态文件（之前退出登录时被清掉了）。`
                    : linksMeta.error}
                </p>
                <p className="font-medium text-foreground">
                  不影响切号：直接点击下方「确认切换」，就会把「{targetLabel}」的登录态写入官方客户端并重启生效。
                </p>
              </AlertDescription>
            </Alert>
          )}
          {linksMeta?.error && !benignLinksError && (
            <Alert variant="destructive" className="min-w-0 shrink-0">
              <CircleAlert />
              <AlertTitle>无法检查会话（不影响仅切换账号）</AlertTitle>
              <AlertDescription className="min-w-0 space-y-1 break-all">
                <p>{linksMeta.error}</p>
                <p>不勾选会话复制或同步时，仍可点击下方「确认切换」仅切换登录账号。</p>
              </AlertDescription>
            </Alert>
          )}
          {linksMeta?.storeStatus === "unavailable" && (
            <Alert variant="warning" className="min-w-0 shrink-0">
              <CircleAlert />
              <AlertTitle>同步记录不可用</AlertTitle>
              <AlertDescription className="min-w-0 break-all">
                {`${linksMeta.storeError || "原因未知"}；本次不会同步任何会话，请处理后重试。`}
              </AlertDescription>
            </Alert>
          )}

          {sourceOptions.length > 0 && (
            <div className="flex min-w-0 shrink-0 flex-wrap items-center gap-2 rounded-md border bg-muted/25 px-3 py-2">
              <span className="shrink-0 text-xs text-muted-foreground">会话来源</span>
              {sourceOptions.map((option) => {
                const active = sourceVariant === option.variant && currentUid === option.uid;
                return (
                  <Button
                    key={`${option.variant}:${option.uid}`}
                    type="button"
                    size="sm"
                    variant={active ? "default" : "outline"}
                    className="h-7 min-w-0 gap-1 text-xs"
                    disabled={busy || loadingSessions}
                    onClick={() => void switchSource(option)}
                    title={`使用${variantLabel(option.variant)}账号「${option.name}」作为会话复制/同步来源（登录态仍按目标账号所属版本生效）`}
                  >
                    <span className="max-w-[14rem] truncate">
                      {variantLabel(option.variant)} · {option.name}
                    </span>
                  </Button>
                );
              })}
              <span className="shrink-0 text-xs text-muted-foreground">
                {crossVariant ? "跨版本复制 · 登录按目标版本" : "同版本复制"}
              </span>
            </div>
          )}

          {linksAvailable ? (
            <Tabs
              value={tab}
              onValueChange={(value) => setTab(value as "links" | "copy")}
              className="flex min-h-0 flex-col gap-3 overflow-hidden"
            >
              <TabsList className="h-auto w-full shrink-0 justify-start gap-5 rounded-none border-b border-border bg-transparent p-0">
                <TabsTrigger value="links" className={TAB_TRIGGER_CLASS}>
                  关联会话
                  {tabCount(linksMeta?.groupCount ?? 0)}
                </TabsTrigger>
                <TabsTrigger value="copy" className={TAB_TRIGGER_CLASS}>
                  复制会话
                  {tabCount(copyCount)}
                </TabsTrigger>
              </TabsList>
              {/* forceMount：切换 tab 不得卸载另一侧，否则关联勾选会被预览重拉重置。 */}
              <TabsContent
                value="links"
                forceMount
                className="min-h-0 overflow-y-auto data-[state=inactive]:hidden data-[state=active]:animate-in data-[state=active]:fade-in-0 data-[state=active]:duration-150"
              >
                {sourceVariant !== null ? (
                  <SessionSyncSection
                    open={open}
                    account={account}
                    sourceAccountId={sourceAccountId ?? ""}
                    disabled={busy}
                    onChange={(state) => {
                      setSyncSelections(state.selections);
                      setSyncGroups(state.groups);
                    }}
                    onMetaChange={setLinksMeta}
                  />
                ) : (
                  <LinksSkeleton />
                )}
              </TabsContent>
              <TabsContent
                value="copy"
                forceMount
                className="min-h-0 space-y-2 overflow-y-auto data-[state=inactive]:hidden data-[state=active]:animate-in data-[state=active]:fade-in-0 data-[state=active]:duration-150"
              >
                {copyTabContent}
              </TabsContent>
            </Tabs>
          ) : (
            <div className="min-h-0 space-y-2 overflow-y-auto">{copyTabContent}</div>
          )}

          <div className="flex shrink-0 items-center justify-between gap-3 rounded-md border bg-muted/25 px-3 py-2.5">
            <div className="min-w-0 space-y-0.5">
              <div className="text-xs font-medium">热切换（不重启官方客户端）</div>
              <div className="text-xs text-muted-foreground">
                {canHotSwitch
                  ? "直接写入登录态并清理退出标记，由客户端自动重载；勾选复制/同步会话时自动改为重启模式。"
                  : "当前已选择会话或空间复制/同步，需要先关闭客户端写入，因此本次将重启。"}
              </div>
            </div>
            <Switch
              checked={canHotSwitch && hotSwitch}
              onCheckedChange={setHotSwitch}
              disabled={!canHotSwitch || busy}
              aria-label="热切换不重启客户端"
            />
          </div>
        </div>

        <DialogFooter className="shrink-0 sm:justify-between">
          <div className="min-w-0 space-y-0.5">
            <div className="text-sm font-medium">{summaryMain}</div>
            {summarySub && <div className="text-xs text-muted-foreground">{summarySub}</div>}
          </div>
          <div className="flex shrink-0 gap-2">
            <Button variant="outline" onClick={() => onOpenChange(false)} disabled={busy}>
              取消
            </Button>
            <Button onClick={doSwitch} disabled={busy}>
              {busy ? "切换中…" : "确认切换"}
            </Button>
          </div>
        </DialogFooter>
        </div>
        </DialogAutoHeight>
      </DialogContent>
    </Dialog>
  );
}

