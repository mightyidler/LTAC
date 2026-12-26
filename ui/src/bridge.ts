import type { Snapshot } from './model';

export const desktop = false;
const preview = import.meta.env.DEV ? await import('../dev/bridge') : null;

function devBridge() {
  if (!preview) throw new Error('The legacy UI is a development preview.');
  return preview;
}

export type UpdateResult = { status: 'latest' | 'installed'; version: string };
export async function appUpdateState(): Promise<{ version: string; completed: boolean }> {
  return devBridge().appUpdateState();
}
export async function checkAppUpdate(progress: () => void): Promise<UpdateResult> {
  return devBridge().checkAppUpdate(progress);
}
export async function connect(onState: (state: Snapshot) => void, _onOpen?: (state: Snapshot) => void) {
  return devBridge().connect(onState);
}
export async function command(name: string, args: Record<string, unknown> = {}): Promise<Snapshot> {
  return devBridge().command(name, args);
}
export async function windowAction(_action: 'minimize' | 'close' | 'drag') {
  // Window controls are kept in the preview to compare layout.
}
