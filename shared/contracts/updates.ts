export type UpdateKind = 'windows' | 'linux' | 'docker' | 'manual';
export type UpdateState = {
  currentVersion: string; latestVersion: string; available: boolean; releaseUrl: string; checkedAt: number;
  status: 'idle' | 'checking' | 'current' | 'available' | 'error' | 'downloading' | 'installing';
  error: string; kind: UpdateKind; canInstall: boolean; progress?: number;
};
