import type { ReactNode } from "react";
import { ChevronDown, ChevronRight, Folder } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import type { Session } from "@/lib/types";

/**
 * WorkBuddy 会话树（切号弹窗与「会话管理」页共用）：
 * 任务（playground）平铺，空间按文件夹（cwd 最后一段）分组，头部三态勾选。
 *
 * 只负责展示与收集：勾选集合与展开集合都由调用方持有（与切号弹窗的既有契约一致）。
 */

export type FolderGroup = { key: string; label: string; sessions: Session[] };
export type KindGroup = {
  key: "task" | "space";
  label: string;
  count: number;
  sessions: Session[];
  folders?: FolderGroup[];
};

export function selectionState(sessions: Session[], selected: Set<string>) {
  const ids = sessions.map((s) => s.id);
  const n = ids.filter((id) => selected.has(id)).length;
  return { allOn: n === ids.length && ids.length > 0, someOn: n > 0 && n < ids.length };
}

export function TreeCheckbox({
  allOn,
  someOn,
  onChange,
  ariaLabel,
}: {
  allOn: boolean;
  someOn: boolean;
  onChange: () => void;
  ariaLabel: string;
}) {
  return (
    <input
      type="checkbox"
      className="size-3.5 shrink-0 cursor-pointer accent-primary"
      checked={allOn}
      ref={(el) => {
        if (el) el.indeterminate = someOn;
      }}
      onChange={onChange}
      aria-label={ariaLabel}
    />
  );
}

export function SessionPickRow({
  session,
  checked,
  indentClass,
  onToggle,
  trailing,
}: {
  session: Session;
  checked: boolean;
  indentClass: string;
  onToggle: () => void;
  /** 行尾附加内容（会话管理页展示副本状态）；缺省不渲染。 */
  trailing?: ReactNode;
}) {
  return (
    <label
      className={`flex cursor-pointer items-center gap-2.5 rounded-md py-1.5 pr-2 hover:bg-accent/50 ${indentClass}`}
    >
      <input
        type="checkbox"
        className="size-3.5 shrink-0 cursor-pointer accent-primary"
        checked={checked}
        onChange={onToggle}
      />
      <span className="min-w-0 flex-1 truncate text-sm" title={session.title}>
        {session.title}
      </span>
      {session.hasHistory && (
        <Badge variant="outline" className="shrink-0 text-[10px]">
          有内容
        </Badge>
      )}
      {trailing}
    </label>
  );
}

/** WorkBuddy 侧栏文件夹名：cwd 最后一段。 */
export function sessionFolderLabel(cwd: string): string {
  const normalized = cwd.trim().replace(/[\\/]+$/, "");
  if (!normalized) return "未分组";
  const parts = normalized.split(/[\\/]/);
  return parts[parts.length - 1] || normalized;
}

/** 按工作目录分组，文件夹顺序跟会话一样按最近活动排。 */
export function groupSessionsByFolder(sessions: Session[]): FolderGroup[] {
  const groups = new Map<string, Session[]>();
  const order: string[] = [];
  for (const session of sessions) {
    const key = session.cwd.trim() || "__none__";
    let list = groups.get(key);
    if (!list) {
      list = [];
      groups.set(key, list);
      order.push(key);
    }
    list.push(session);
  }
  return order.map((key) => ({
    key,
    label: key === "__none__" ? "未分组" : sessionFolderLabel(key),
    sessions: groups.get(key) ?? [],
  }));
}

/** 对齐 WorkBuddy 侧栏：任务（playground）平铺，空间按文件夹分组。 */
export function buildSessionTree(sessions: Session[]): KindGroup[] {
  const tasks = sessions.filter((s) => s.isPlayground);
  const spaces = sessions.filter((s) => !s.isPlayground);
  const groups: KindGroup[] = [];
  if (tasks.length > 0) {
    groups.push({ key: "task", label: "任务", count: tasks.length, sessions: tasks });
  }
  if (spaces.length > 0) {
    const folders = groupSessionsByFolder(spaces);
    groups.push({
      key: "space",
      label: "空间",
      count: folders.length,
      sessions: spaces,
      folders,
    });
  }
  return groups;
}

/**
 * 会话树列表：任务 / 空间（按文件夹）分组，组头三态勾选与折叠。
 *
 * 勾选与展开集合由调用方持有；`renderTrailing` 用于行尾附加内容
 * （会话管理页展示副本状态），缺省与切号弹窗的渲染逐字一致。
 */
export function SessionTreeList({
  sessions,
  spaceFolders,
  emptySpaceSelection,
  selected,
  expanded,
  onToggleSession,
  onToggleGroup,
  onToggleExpanded,
  renderTrailing,
  className,
}: {
  sessions: Session[];
  /** 已注册空间目录：用于补全「暂无任务」的空分组（切号弹窗传，会话管理页不传即不变）。 */
  spaceFolders?: string[];
  /** 空分组的勾选集合与切换回调（传入时空分组提供勾选框，可勾选复制空间本身）。 */
  emptySpaceSelection?: {
    selected: Set<string>;
    onToggle: (key: string) => void;
    /** 分组头全选/取消时批量设置空分组；缺省时退化为逐个 onToggle。 */
    onSetSelected?: (keys: string[], checked: boolean) => void;
  };
  selected: Set<string>;
  /** 展开的节点：任务 / 空间 / 文件夹 key。 */
  expanded: Set<string>;
  onToggleSession: (id: string) => void;
  onToggleGroup: (ids: string[]) => void;
  onToggleExpanded: (key: string) => void;
  renderTrailing?: (session: Session) => ReactNode;
  className?: string;
}) {
  const tree = buildSessionTree(sessions);
  if (spaceFolders && spaceFolders.length > 0) {
    const norm = (s: string) => s.trim().replace(/\\/g, "/").replace(/\/+$/, "");
    const spaceKind = tree.find((g) => g.key === "space");
    const folders: FolderGroup[] = spaceKind?.folders ? [...spaceKind.folders] : [];
    const present = new Set(folders.map((f) => norm(f.key)));
    for (const raw of spaceFolders) {
      const key = norm(raw);
      if (!key || present.has(key)) continue;
      present.add(key);
      folders.push({ key, label: sessionFolderLabel(key), sessions: [] });
    }
    if (spaceKind) {
      spaceKind.folders = folders;
      spaceKind.count = folders.length;
    } else if (folders.length > 0) {
      tree.push({ key: "space", label: "空间", count: folders.length, sessions: [], folders });
    }
  }
  return (
    <div className={className}>
      {tree.map((kind) => {
        const kindOpen = expanded.has(kind.key);
        // 空空间分组（暂无任务）的勾选状态保存在 emptySpaceSelection 中，分组头的
        // 全选/半选必须一并统计，否则只有空空间时全选框永远无效、混合选择时状态也不一致。
        const emptyFolders = emptySpaceSelection
          ? (kind.folders ?? []).filter((folder) => folder.sessions.length === 0)
          : [];
        const emptySelectedCount = emptySpaceSelection
          ? emptyFolders.filter((folder) => emptySpaceSelection.selected.has(folder.key))
              .length
          : 0;
        const selectedSessionCount = kind.sessions.filter((s) => selected.has(s.id)).length;
        const selectableCount = kind.sessions.length + emptyFolders.length;
        const selectedCount = selectedSessionCount + emptySelectedCount;
        const kindAllOn = selectableCount > 0 && selectedCount === selectableCount;
        const kindSomeOn = selectedCount > 0 && selectedCount < selectableCount;
        const toggleKind = () => {
          const shouldSelect = !kindAllOn;
          for (const session of kind.sessions) {
            if (selected.has(session.id) !== shouldSelect) onToggleSession(session.id);
          }
          if (emptySpaceSelection && emptyFolders.length > 0) {
            const keys = emptyFolders.map((folder) => folder.key);
            if (emptySpaceSelection.onSetSelected) {
              emptySpaceSelection.onSetSelected(keys, shouldSelect);
            } else {
              for (const key of keys) {
                if (emptySpaceSelection.selected.has(key) !== shouldSelect) {
                  emptySpaceSelection.onToggle(key);
                }
              }
            }
          }
        };
        return (
          <div key={kind.key} className="mb-0.5">
            <div className="sticky top-0 z-10 flex items-center gap-1.5 rounded-md bg-background px-1.5 py-1">
              <TreeCheckbox
                allOn={kindAllOn}
                someOn={kindSomeOn}
                onChange={toggleKind}
                ariaLabel={`选择${kind.label}`}
              />
              <button
                type="button"
                className="flex min-w-0 flex-1 cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left hover:bg-accent/50"
                onClick={() => onToggleExpanded(kind.key)}
                aria-expanded={kindOpen}
                aria-label={`${kindOpen ? "折叠" : "展开"}${kind.label}`}
              >
                <span className="min-w-0 flex-1 truncate text-sm font-medium">
                  {kind.label}
                  <span className="ml-1 font-normal text-muted-foreground">({kind.count})</span>
                </span>
                {kindOpen ? (
                  <ChevronDown className="size-3.5 shrink-0 text-muted-foreground" />
                ) : (
                  <ChevronRight className="size-3.5 shrink-0 text-muted-foreground" />
                )}
              </button>
            </div>
            {kindOpen &&
              kind.key === "task" &&
              kind.sessions.map((s) => (
                <SessionPickRow
                  key={s.id}
                  session={s}
                  checked={selected.has(s.id)}
                  indentClass="pl-7"
                  onToggle={() => onToggleSession(s.id)}
                  trailing={renderTrailing?.(s)}
                />
              ))}
            {kindOpen &&
              kind.folders?.map((folder) => {
                const folderOpen = expanded.has(folder.key);
                const folderSel = selectionState(folder.sessions, selected);
                if (folder.sessions.length === 0) {
                  const checked = emptySpaceSelection?.selected.has(folder.key) ?? false;
                  const onToggleEmpty = () => emptySpaceSelection?.onToggle(folder.key);
                  return (
                    <div key={folder.key}>
                      <div className="flex items-center gap-1.5 px-1.5 py-0.5 pl-7">
                        {emptySpaceSelection ? (
                          <TreeCheckbox
                            allOn={checked}
                            someOn={false}
                            onChange={onToggleEmpty}
                            ariaLabel={`选择空间 ${folder.label}`}
                          />
                        ) : (
                          <span className="size-3.5 shrink-0" aria-hidden="true" />
                        )}
                        <Folder className="size-3.5 shrink-0 text-muted-foreground" />
                        <button
                          type="button"
                          disabled={!emptySpaceSelection}
                          onClick={onToggleEmpty}
                          title={emptySpaceSelection ? `勾选复制「${folder.label}」空间分组到目标账号` : folder.label}
                          className="min-w-0 flex-1 truncate rounded px-1 py-0.5 text-left text-sm text-foreground/80 enabled:hover:bg-accent/50"
                        >
                          {folder.label}
                        </button>
                      </div>
                      <div className="pl-14 pb-1 text-xs text-muted-foreground/80">暂无任务</div>
                    </div>
                  );
                }
                return (
                  <div key={folder.key}>
                    <div className="flex items-center gap-1.5 px-1.5 py-0.5 pl-7">
                      <TreeCheckbox
                        allOn={folderSel.allOn}
                        someOn={folderSel.someOn}
                        onChange={() => onToggleGroup(folder.sessions.map((s) => s.id))}
                        ariaLabel={`选择文件夹 ${folder.label}`}
                      />
                      <button
                        type="button"
                        className="flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 rounded px-1 py-0.5 text-left hover:bg-accent/50"
                        onClick={() => onToggleExpanded(folder.key)}
                        aria-expanded={folderOpen}
                        aria-label={`${folderOpen ? "折叠" : "展开"}文件夹 ${folder.label}`}
                      >
                        <Folder className="size-3.5 shrink-0 text-muted-foreground" />
                        <span className="min-w-0 flex-1 truncate text-sm">{folder.label}</span>
                        {folderOpen ? (
                          <ChevronDown className="size-3.5 shrink-0 text-muted-foreground" />
                        ) : (
                          <ChevronRight className="size-3.5 shrink-0 text-muted-foreground" />
                        )}
                      </button>
                    </div>
                    {folderOpen &&
                      folder.sessions.map((s) => (
                        <SessionPickRow
                          key={s.id}
                          session={s}
                          checked={selected.has(s.id)}
                          indentClass="pl-12"
                          onToggle={() => onToggleSession(s.id)}
                          trailing={renderTrailing?.(s)}
                        />
                      ))}
                  </div>
                );
              })}
          </div>
        );
      })}
    </div>
  );
}
