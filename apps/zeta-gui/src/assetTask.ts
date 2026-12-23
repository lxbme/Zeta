import type { AssetTaskProgressDto } from "./types";

// New installer stages (including deployment and activation) stay observable
// until the daemon explicitly reports a terminal state.
export function assetTaskRunning(task?: AssetTaskProgressDto): boolean {
  return !!task && task.stage !== "completed" && task.stage !== "failed";
}
