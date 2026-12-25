import { formatCoreError } from "./core-errors.ts";
import type {
  AnalysisJob,
  AnalysisReceipt,
  AnalysisResult,
  CoreMethods,
  DesktopClient,
} from "./generated/core-api";
export type AnalysisState = Readonly<{
  status: CoreMethods["get_analysis_status"]["result"] | null;
  receipt: AnalysisReceipt | null;
  job: AnalysisJob | null;
  result: AnalysisResult | null;
  requestId: string | null;
  requesting: boolean;
  refreshing: boolean;
  cancelling: boolean;
  statusBusy: boolean;
  error: string;
}>;
const errorText = (error: unknown) => formatCoreError(error);

export function createAnalysisController(
  client: DesktopClient,
  allowed: (method: string) => boolean,
  publish: () => void,
  newId = () => crypto.randomUUID(),
) {
  let state: AnalysisState = {
    status: null,
    receipt: null,
    job: null,
    result: null,
    requestId: null,
    requesting: false,
    refreshing: false,
    cancelling: false,
    statusBusy: false,
    error: "",
  };
  let entry: string | null = null,
    version: number | undefined,
    attachments: string[] = [],
    scope = "",
    disposed = false;
  let generation = 0,
    statusGeneration = 0;
  let intent: (CoreMethods["analyze_message"]["params"] & { question?: string }) | null = null;
  const commit = (patch: Partial<AnalysisState>) => {
    if (!disposed) {
      state = { ...state, ...patch };
      publish();
    }
  };
  const usable = () =>
    Boolean(
      state.status?.configured_model &&
        (state.status.permission_boundary === "linux_bubblewrap_required" ||
          state.status.permission_boundary === "apple_foundation_models"),
    );
  async function refreshStatus() {
    if (disposed || !allowed("get_analysis_status")) return;
    const request = ++statusGeneration;
    commit({ statusBusy: true, error: "" });
    try {
      const status = await client("get_analysis_status", {});
      if (!disposed && request === statusGeneration) commit({ status, statusBusy: false });
    } catch (error) {
      if (!disposed && request === statusGeneration)
        commit({ statusBusy: false, error: errorText(error) });
    }
  }
  async function refreshJob() {
    const jobId = state.receipt?.job_id;
    if (disposed || !jobId || state.cancelling || !allowed("get_analysis_job")) return;
    const request = ++generation;
    commit({ refreshing: true, error: "" });
    try {
      const job = await client("get_analysis_job", { job_id: jobId });
      if (disposed || request !== generation) return;
      const result =
        job.state === "succeeded" && allowed("read_analysis_result")
          ? await client("read_analysis_result", { job_id: jobId })
          : null;
      if (!disposed && request === generation) commit({ job, result, refreshing: false });
    } catch (error) {
      if (!disposed && request === generation)
        commit({ refreshing: false, error: errorText(error) });
    }
  }
  async function submit(question?: string) {
    const method = question === undefined ? "analyze_message" : "answer_message";
    if (
      disposed ||
      state.requesting ||
      state.receipt ||
      !entry ||
      version === undefined ||
      !usable() ||
      !allowed(method)
    )
      return;
    if (question !== undefined && !question.trim()) return;
    intent ??= {
      request_id: newId(),
      entry_id: entry,
      include_body: true,
      attachment_ids: attachments,
      if_source_version: version,
      max_chars: 24000,
      max_passages: 16,
      max_documents: 8,
      ...(question === undefined ? {} : { question: question.trim() }),
    };
    const request = ++generation;
    commit({ requesting: true, requestId: intent.request_id, error: "" });
    try {
      const receipt =
        intent.question === undefined
          ? await client("analyze_message", intent)
          : await client("answer_message", { ...intent, question: intent.question });
      if (!disposed && request === generation) commit({ receipt, requesting: false });
    } catch (error) {
      if (!disposed && request === generation)
        commit({ requesting: false, error: `${errorText(error)} · 重试会使用同一请求标识。` });
    }
  }
  return {
    snapshot: () => state,
    usable,
    refreshStatus,
    refreshJob,
    setScope(
      nextEntry: string,
      nextVersion: number | undefined,
      nextAttachments: readonly string[],
    ) {
      const nextScope = JSON.stringify([nextEntry, nextVersion, [...nextAttachments].sort()]);
      if (disposed || scope === nextScope) return;
      scope = nextScope;
      entry = nextEntry;
      version = nextVersion;
      attachments = [...nextAttachments];
      intent = null;
      ++generation;
      commit({
        receipt: null,
        job: null,
        result: null,
        requestId: null,
        requesting: false,
        refreshing: false,
        cancelling: false,
        error: "",
      });
    },
    request: () => submit(),
    ask: (question: string) => submit(question),
    newRequest() {
      intent = null;
      ++generation;
      commit({
        receipt: null,
        job: null,
        result: null,
        requestId: null,
        requesting: false,
        refreshing: false,
        cancelling: false,
        error: "",
      });
    },
    async cancel() {
      const jobId = state.receipt?.job_id;
      if (disposed || !jobId || state.cancelling || !allowed("cancel_analysis_job")) return;
      const request = ++generation;
      commit({ cancelling: true, refreshing: false, error: "" });
      try {
        const job = await client("cancel_analysis_job", { job_id: jobId });
        if (!disposed && request === generation) commit({ job, result: null, cancelling: false });
      } catch (error) {
        if (!disposed && request === generation)
          commit({ cancelling: false, error: errorText(error) });
      }
    },
    dispose() {
      disposed = true;
      ++generation;
      ++statusGeneration;
    },
  };
}
