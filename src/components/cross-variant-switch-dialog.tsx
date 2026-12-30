import { useEffect, useState } from "react";
import { ArrowLeftRight, Loader2 } from "lucide-react";

import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import * as api from "@/lib/api";
import { displayName } from "@/lib/account-display";
import { accountVariant, variantLabel } from "@/lib/variant";
import { useAccountsStore } from "@/stores/accounts";
import type { AccountMeta, AppStatus, WbVariant } from "@/lib/types";

interface Props {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** 选好目标账号与会话来源账号后交给切号弹窗（登录态仍写入目标账号所属版本） */
  onSelect: (target: AccountMeta, sourceAccountId: string | null) => void;
}

type SourceChoice = {
  key: string;
  variant: WbVariant;
  uid: string;
  accountId: string | null;
  name: string;
  running: boolean;
  foreground: boolean;
};

/**
 * 跨版本切号入口弹窗（账号管理页档位 tab 旁）。
 *
 * 登录态仍按账号所属版本分开（国内版账号登录国内版客户端、国际版账号登录国际版客户端），
 * 但会话可以跨版本互通：选择任一档当前登录账号作为会话来源，目标账号列出两档全部账号。
 */
export function CrossVariantSwitchDialog({ open, onOpenChange, onSelect }: Props) {
  const accounts = useAccountsStore((s) => s.accounts);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [sources, setSources] = useState<SourceChoice[]>([]);
  const [selectedSourceKey, setSelectedSourceKey] = useState<string | null>(null);
  const [currentUidByVariant, setCurrentUidByVariant] = useState<Record<WbVariant, string | null>>({
    cn: null,
    ai: null,
  });

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setLoading(true);
    setError("");
    setSources([]);
    setSelectedSourceKey(null);
    void Promise.all([
      api.getStatus("cn").catch(() => null),
      api.getStatus("ai").catch(() => null),
    ])
      .then(([cn, ai]) => {
        if (cancelled) return;
        setCurrentUidByVariant({
          cn: cn?.current?.uid ?? null,
          ai: ai?.current?.uid ?? null,
        });
        const candidates: Array<{ variant: WbVariant; status: AppStatus | null }> = [
          { variant: "cn", status: cn },
          { variant: "ai", status: ai },
        ];
        const storedAccounts = useAccountsStore.getState().accounts;
        const choices: SourceChoice[] = [];
        for (const { variant, status } of candidates) {
          const uid = status?.current?.uid ?? null;
          if (!uid) continue;
          const matched = storedAccounts.find((item) => item.uid === uid) ?? null;
          choices.push({
            key: `${variant}:${uid}`,
            variant,
            uid,
            accountId: matched?.id ?? null,
            name: matched ? displayName(matched) : uid,
            running: Boolean(status?.running),
            foreground: Boolean(status?.foreground),
          });
        }
        setSources(choices);
        // 默认优先「前台 / 最靠前窗口」所在档位；其次正在运行且已登录的档位（国内版优先）。
        const chosen =
          choices.find((choice) => choice.foreground) ??
          choices.find((choice) => choice.running) ??
          choices[0] ??
          null;
        setSelectedSourceKey(chosen?.key ?? null);
        if (!chosen) {
          setError("未检测到当前登录的 WorkBuddy 账号，请先在任一档位登录后再跨版本切号");
        }
      })
      .catch((e) => {
        if (!cancelled) setError(api.asError(e));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [open]);

  const selectedSource = sources.find((choice) => choice.key === selectedSourceKey) ?? null;
  const targets = selectedSource
    ? accounts.filter((item) => item.uid !== selectedSource.uid)
    : [];
  const otherVariant = selectedSource
    ? (selectedSource.variant === "cn" ? "ai" : "cn")
    : null;
  const crossTargets = otherVariant
    ? targets.filter((item) => accountVariant(item) === otherVariant)
    : [];
  const sameTargets = selectedSource
    ? targets.filter((item) => accountVariant(item) === selectedSource.variant)
    : [];

  function renderTarget(target: AccountMeta) {
    const targetVariant = accountVariant(target);
    return (
      <div key={target.id} className="flex items-center gap-3 px-3 py-2.5">
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-2">
            <span className="min-w-0 truncate text-sm font-medium">{displayName(target)}</span>
            <Badge variant="outline" className="shrink-0 text-[10px]">
              {variantLabel(targetVariant)}
            </Badge>
            {currentUidByVariant[targetVariant] === target.uid && (
              <Badge variant="secondary" className="shrink-0 text-[10px]">
                当前登录
              </Badge>
            )}
          </div>
          {target.email && (
            <div className="mt-0.5 truncate text-xs text-muted-foreground">{target.email}</div>
          )}
        </div>
        <Button
          size="sm"
          variant="outline"
          className="shrink-0"
          onClick={() => onSelect(target, selectedSource?.accountId ?? null)}
        >
          切换到此账号
        </Button>
      </div>
    );
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="min-w-0 sm:max-w-lg">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <ArrowLeftRight className="size-4" />
            跨版本切号
          </DialogTitle>
          <DialogDescription>
            登录仍按账号所属版本分开（国内版账号登录国内版客户端、国际版账号登录国际版客户端）；会话可跨版本互相读取、复制并建立关联。
          </DialogDescription>
        </DialogHeader>

        {loading ? (
          <div className="flex items-center justify-center gap-2 py-8 text-sm text-muted-foreground">
            <Loader2 className="size-4 animate-spin" /> 正在检测当前登录账号…
          </div>
        ) : error ? (
          <Alert variant="destructive" className="min-w-0">
            <AlertDescription className="break-all">{error}</AlertDescription>
          </Alert>
        ) : (
          <div className="space-y-4">
            <div className="rounded-md border bg-muted/30 px-3 py-2.5">
              <div className="text-xs text-muted-foreground">会话来源（当前登录账号，可切换）</div>
              <div className="mt-1.5 flex flex-wrap gap-2">
                {sources.map((choice) => (
                  <Button
                    key={choice.key}
                    type="button"
                    size="sm"
                    variant={choice.key === selectedSourceKey ? "default" : "outline"}
                    className="h-7 max-w-full gap-1 text-xs"
                    onClick={() => setSelectedSourceKey(choice.key)}
                  >
                    <span className="max-w-[13rem] truncate">
                      {variantLabel(choice.variant)} · {choice.name}
                    </span>
                  </Button>
                ))}
              </div>
              {selectedSource && !selectedSource.accountId && (
                <p className="mt-1 text-xs text-amber-600 dark:text-amber-400">
                  该来源账号不在本机账号库中：可以切换，但复制会话需要先在账号页导入它。
                </p>
              )}
            </div>

            <div className="space-y-2">
              <div className="text-xs font-medium text-muted-foreground">
                选择目标账号（登录态写入其所属版本）
              </div>
              {targets.length === 0 ? (
                <div className="rounded-md border border-dashed px-3 py-5 text-center text-xs text-muted-foreground">
                  暂无其他账号，请先添加国内版或国际版账号。
                </div>
              ) : (
                <div className="max-h-[min(20rem,45vh)] space-y-2 overflow-y-auto">
                  {crossTargets.length > 0 && otherVariant && (
                    <div className="overflow-hidden rounded-md border">
                      <div className="border-b bg-muted/40 px-3 py-1.5 text-[11px] font-medium text-muted-foreground">
                        {variantLabel(otherVariant)}账号 · 跨版本会话互通
                      </div>
                      <div className="divide-y">{crossTargets.map(renderTarget)}</div>
                    </div>
                  )}
                  {sameTargets.length > 0 && selectedSource && (
                    <div className="overflow-hidden rounded-md border">
                      <div className="border-b bg-muted/40 px-3 py-1.5 text-[11px] font-medium text-muted-foreground">
                        {variantLabel(selectedSource.variant)}账号 · 同版本
                      </div>
                      <div className="divide-y">{sameTargets.map(renderTarget)}</div>
                    </div>
                  )}
                </div>
              )}
            </div>

            <p className="text-xs text-muted-foreground">
              下一步的切号弹窗会列出所选来源账号的会话：勾选后可复制到任意目标账号并建立关联；不勾选则只切换登录态。
            </p>
          </div>
        )}

        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            取消
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
