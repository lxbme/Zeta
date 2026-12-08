import * as React from "react";
import { Slot } from "@radix-ui/react-slot";
import { cva, type VariantProps } from "class-variance-authority";
import { cn } from "../../lib/utils";

const buttonVariants = cva(
  "inline-flex items-center justify-center gap-1.5 whitespace-nowrap rounded-[7px] text-[12px] font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3b82f6]/50 disabled:pointer-events-none disabled:opacity-45 cursor-pointer select-none",
  {
    variants: {
      variant: {
        default: "bg-[#3b82f6] text-white hover:bg-[#2563eb]",
        secondary: "bg-[#26262a] text-[#e4e4e7] border border-white/[0.08] hover:bg-[#2e2e33]",
        outline:
          "border border-white/[0.11] bg-transparent text-[#d4d4d8] hover:bg-white/[0.05] hover:text-white",
        ghost: "text-[#9a9aa4] hover:bg-white/[0.06] hover:text-[#ececee]",
        destructive:
          "border border-red-500/25 bg-red-500/10 text-red-400 hover:bg-red-500/18",
      },
      size: {
        default: "h-8 px-3",
        sm: "h-7.5 px-2.5 text-[12px]",
        xs: "h-7 px-2.5 text-[11.5px]",
        icon: "h-7.5 w-7.5",
      },
    },
    defaultVariants: {
      variant: "default",
      size: "default",
    },
  }
);

export interface ButtonProps
  extends React.ButtonHTMLAttributes<HTMLButtonElement>,
    VariantProps<typeof buttonVariants> {
  asChild?: boolean;
}

export const Button = React.forwardRef<HTMLButtonElement, ButtonProps>(
  ({ className, variant, size, asChild = false, ...props }, ref) => {
    const Comp = asChild ? Slot : "button";
    return <Comp className={cn(buttonVariants({ variant, size, className }))} ref={ref} {...props} />;
  }
);
Button.displayName = "Button";
