// Mirrors crates/idea-core/src/crash/mod.rs.

export type CrashConfidence = "high" | "medium" | "low";

export interface CrashModRef {
  id?: string;
  name: string;
  /** Relative to the instance, e.g. `mods/sodium.jar`. */
  path?: string;
  version?: string;
}

export type CrashFixAction =
  | { type: "disableMod"; path: string; name: string }
  | { type: "setMemory"; maxMemory: number }
  | { type: "setJava"; major: number }
  | { type: "verifyFiles" };

export interface CrashFinding {
  kind: string;
  confidence: CrashConfidence;
  title: string;
  detail: string;
  mods: CrashModRef[];
  evidence: string[];
  actions: CrashFixAction[];
}

export interface CrashSource {
  kind: "crashReport" | "latestLog" | "hsErr" | "output";
  path?: string;
}

export interface CrashDiagnosis {
  instanceId: string;
  instanceName: string;
  exitCode?: number;
  summary: string;
  exception?: string;
  findings: CrashFinding[];
  sources: CrashSource[];
  /** Log lines from shortly before the first error to the end of the run. */
  logExcerpt?: string;
}
