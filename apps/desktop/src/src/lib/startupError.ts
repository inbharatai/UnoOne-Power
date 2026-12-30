export function startupFailureMessage(error: unknown, modelStatus: string | null): string {
  const detail = error instanceof Error ? error.message : String(error);
  if (modelStatus === 'LOADED' || modelStatus === 'GENERATING') {
    return `Model startup check failed; Model Manager still reports ${modelStatus}. ${detail}`;
  }
  return `Limited mode: ${detail}`;
}
