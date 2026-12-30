import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Keyboard } from "lucide-react";
import graphiteUp from "../assets/keyboard/graphite-up.webp";
import graphiteDown from "../assets/keyboard/graphite-down.webp";
import porcelainUp from "../assets/keyboard/porcelain-up.webp";
import porcelainDown from "../assets/keyboard/porcelain-down.webp";
import { PanelSurface } from "./ui/PanelSurface";

const examples = {
  smart: { start: "tijiao", input: "tijiao github", result: "提交 GitHub" },
  classic: { start: "shi", input: "shijie", result: "世界" },
  offline: { start: "mingtian", input: "mingtianjian", result: "明天见" },
};

type Phase = "idle" | "typing" | "ready" | "pressed" | "committed";

export function InputPreview({ example, dark }: { example: keyof typeof examples; dark: boolean }) {
  const [phase, setPhase] = useState<Phase>("idle");
  const timers = useRef<number[]>([]);
  const classic = example === "classic";
  const { start, input, result } = examples[example];

  // Reset the demonstration without remounting the artwork when the daemon
  // returns a different preset during startup.
  useLayoutEffect(() => {
    setPhase("idle");
    return () => timers.current.forEach(id => window.clearTimeout(id));
  }, [example]);

  const play = useCallback(() => {
    timers.current.forEach(id => window.clearTimeout(id));
    const reduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    const step = (phase: Phase, ms: number) => window.setTimeout(() => setPhase(phase), ms);
    if (reduced) {
      setPhase("committed");
      timers.current = [step("idle", 1300)];
      return;
    }
    setPhase("typing");
    timers.current = [step("ready", 270), step("pressed", 710), step(classic ? "committed" : "idle", 850)];
    if (classic) timers.current.push(step("idle", 2150));
  }, [classic]);

  useEffect(() => {
    // Focused controls, editors and dialogs own Space. The preview is itself a native button.
    const shortcut = (e: KeyboardEvent) => {
      if (e.key !== " " || e.target !== document.body || e.defaultPrevented || e.isComposing ||
          e.ctrlKey || e.altKey || e.metaKey || e.shiftKey || document.querySelector('dialog[open], [aria-modal="true"]')) return;
      e.preventDefault();
      if (!e.repeat) play();
    };
    window.addEventListener("keydown", shortcut);
    return () => window.removeEventListener("keydown", shortcut);
  }, [play]);

  const typing = phase === "typing";
  const candidates = classic && !typing && phase !== "committed";
  const waiting = !classic && (phase === "ready" || phase === "pressed");
  const display = typing ? start : waiting ? input : example === "smart" ? <>提交 <span>GitHub</span></> : result;

  return (
    <button className="input-preview" type="button" data-phase={phase} onClick={play}
      aria-keyshortcuts="Space" aria-label={`演示输入 ${input}，按空格得到${result}`} title="点击或按空格演示">
      <PanelSurface outlined>
        <span className="preview-keyboard">
          <img src={dark ? graphiteUp : porcelainUp} alt="" draggable={false} decoding="sync" />
          <img src={dark ? graphiteDown : porcelainDown} alt="" draggable={false} decoding="sync" />
        </span>
      </PanelSurface>
      <span className="preview-label">
        <Keyboard size={18} />
        {typing ? "正在输入" : waiting ? "按空格转换" : input}
        {phase === "idle" && <kbd className="panel-key"><PanelSurface outlined />空格</kbd>}
      </span>
      {candidates ? (
        <span className="preview-candidates">
          <PanelSurface outlined />
          {["世界", "时节", "视界"].map((word, index) => (
            <span key={word} className={index === 0 ? "preview-candidate selected" : "preview-candidate"}>
              {index === 0 && <PanelSurface />}<small>{index + 1}</small>{word}
            </span>
          ))}
        </span>
      ) : (
        <span className="preview-result">{display}</span>
      )}
    </button>
  );
}
