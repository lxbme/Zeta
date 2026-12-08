import * as React from "react";
import { cva, type VariantProps } from "class-variance-authority";
import { cn } from "../../lib/utils";

const badgeVariants = cva(
  "inline-flex items-center gap-1 rounded-[5px] px-1.5 py-0.5 text-[11px] font-medium whitespace-nowrap",
  {
    variants: {
      variant: {
        default: "bg-[#3b82f6]/15 text-[#7cb1ff]",
        secondary: "bg-white/[0.06] text-[#a1a1aa]",
        outline: "border border-white/[0.1] text-[#8f8f99]",
        success: "bg-emerald-500/12 text-emerald-400",
        warning: "bg-amber-500/12 text-amber-400",
        destructive: "bg-red-500/12 text-red-400",
        info: "bg-[#3b82f6]/15 text-[#7cb1ff]",
        violet: "bg-white/[0.07] text-[#d4d4d8]",
      },
    },
    defaultVariants: {
      variant: "secondary",
    },
  }
);

export interface BadgeProps
  extends React.HTMLAttributes<HTMLSpanElement>,
    VariantProps<typeof badgeVariants> {}

export function Badge({ className, variant, ...props }: BadgeProps) {
  return <span className={cn(badgeVariants({ variant }), className)} {...props} />;
}
