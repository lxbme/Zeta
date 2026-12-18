const modifierCodes: Record<string, string> = {
  ControlLeft: "LeftCtrl", ControlRight: "RightCtrl",
  AltLeft: "LeftAlt", AltRight: "RightAlt",
  ShiftLeft: "LeftShift", ShiftRight: "RightShift",
  MetaLeft: "Super", MetaRight: "Super",
};

const labels: Record<string, string> = {
  LeftCtrl: "左 Ctrl", RightCtrl: "右 Ctrl", LeftAlt: "左 Alt", RightAlt: "右 Alt",
  LeftShift: "左 Shift", RightShift: "右 Shift", Space: "空格", Minus: "-", Equal: "=",
  BracketLeft: "[", BracketRight: "]", Semicolon: ";", Quote: "'", Backquote: "`",
  Backslash: "\\", Comma: ",", Period: ".", Slash: "/",
};

export function hotkeyLabel(value: string) {
  return value.split("+").map((key) => labels[key] ?? key).join(" + ");
}

type Key = Pick<KeyboardEvent, "code" | "ctrlKey" | "shiftKey" | "altKey" | "metaKey">;

export function singleModifier(code: string) {
  return modifierCodes[code];
}

export function recordedHotkey(event: Key): string | undefined {
  const { code, ctrlKey, altKey, shiftKey, metaKey } = event;
  const key = code.replace(/^Key(?=[A-Z]$)|^Digit(?=[0-9]$)/, "");
  const special = /^(F([1-9]|1[0-9]|2[0-4])|Insert|Home|End|PageUp|PageDown)$/.test(key);
  if (!special && !(/^[A-Z0-9]$/.test(key) || key in labels)) return;
  if (!special && !(ctrlKey || altKey || metaKey)) return;
  return [ctrlKey && "Ctrl", altKey && "Alt", shiftKey && "Shift", metaKey && "Super", key]
    .filter(Boolean).join("+");
}
