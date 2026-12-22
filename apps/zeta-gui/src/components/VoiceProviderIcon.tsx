import { SlidersHorizontal } from "lucide-react";
import alibabaCloud from "../assets/voice/alibaba-cloud.svg";
import volcengine from "../assets/voice/volcengine.svg";
import openRouter from "../assets/voice/openrouter.svg";
import openRouterDark from "../assets/voice/openrouter-dark.svg";
import type { VoiceProvider } from "../types";

// Allow for the different proportions of each mark at the same optical size.
const marks = {
  bailian: { src: alibabaCloud, size: "w-6" },
  doubao: { src: volcengine, size: "w-[21px] -translate-y-px" },
  openrouter: { src: openRouter, size: "w-[22px] [[data-theme=dark]_&]:hidden" },
};

export function VoiceProviderIcon({ provider }: { provider: VoiceProvider }) {
  const mark = provider === "custom" ? null : marks[provider];
  return (
    <span aria-hidden className="grid size-9 shrink-0 place-items-center rounded-[10px] border border-border/70 bg-popover shadow-xs/5">
      {mark
        ? <img src={mark.src} alt="" className={mark.size} draggable={false} />
        : <SlidersHorizontal className="size-[18px] text-foreground/75" />}
      {provider === "openrouter" && <img src={openRouterDark} alt="" className="hidden w-[22px] [[data-theme=dark]_&]:block" draggable={false} />}
    </span>
  );
}
