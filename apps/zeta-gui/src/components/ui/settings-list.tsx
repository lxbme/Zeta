import * as React from "react";
import { cn } from "../../lib/utils";

export function SettingsSection({
  title,
  action,
  className,
  children,
}: {
  title: string;
  action?: React.ReactNode;
  className?: string;
  children: React.ReactNode;
}) {
  return (
    <section className={cn("space-y-2", className)}>
      <div className="flex items-center justify-between px-1">
        <h2 className="text-[12px] font-medium text-[#8f8f99]">{title}</h2>
        {action}
      </div>
      {children}
    </section>
  );
}

export function SettingsGroup({
  className,
  children,
}: {
  className?: string;
  children: React.ReactNode;
}) {
  return (
    <div
      className={cn(
        "rounded-[10px] border border-white/[0.08] bg-[#19191c] divide-y divide-white/[0.06]",
        className
      )}
    >
      {children}
    </div>
  );
}

export function SettingsRow({
  title,
  description,
  children,
  className,
}: {
  title: React.ReactNode;
  description?: React.ReactNode;
  children?: React.ReactNode;
  className?: string;
}) {
  return (
    <div
      className={cn(
        "flex flex-col gap-3 px-4 py-3.5 sm:flex-row sm:items-center sm:justify-between sm:gap-6",
        className
      )}
    >
      <div className="min-w-0 flex-1">
        <div className="text-[13px] font-medium text-[#ececee]">{title}</div>
        {description && (
          <div className="mt-0.5 text-[12px] text-[#8b8b96] leading-relaxed">{description}</div>
        )}
      </div>
      {children && <div className="shrink-0">{children}</div>}
    </div>
  );
}
