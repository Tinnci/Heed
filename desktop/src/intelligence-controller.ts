import type {
  BackgroundIndexingStatus,
  ContentSearchPage,
  CoreMethods,
  DesktopClient,
  SemanticStatus,
} from "./generated/core-api";
import { formatCoreError } from "./core-errors.ts";
import { createContentController } from "./content-controller.ts";

export type IntelligenceState = Readonly<{
  capabilities: readonly string[];
  background: BackgroundIndexingStatus | null;
  semantic: SemanticStatus | null;
  statusBusy: boolean;
  statusError: string;
  query: string;
  mode: "lexical" | "hybrid";
  page: ContentSearchPage | null;
  searching: boolean;
  searchError: string;
  analysis: CoreMethods["get_analysis_status"]["result"] | null;
  queueBusy: boolean;
  queueMessage: string;
  modelBusy: boolean;
  modelMessage: string;
}>;

// Each instance belongs to one profile/page. Status and search have independent
// generations so a refresh cannot replace a newer pause or search result.
const errorText = (error: unknown) => formatCoreError(error);

export function createIntelligenceController(client: DesktopClient, publish: () => void) {
  let state: IntelligenceState = {
    capabilities: [],
    background: null,
    semantic: null,
    statusBusy: false,
    statusError: "",
    analysis: null,
    queueBusy: false,
    queueMessage: "",
    modelBusy: false,
    modelMessage: "",
    query: "",
    mode: "lexical",
    page: null,
    searching: false,
    searchError: "",
  };
  let statusGeneration = 0,
    searchGeneration = 0,
    queueGeneration = 0,
    modelGeneration = 0,
    disposed = false;
  const commit = (patch: Partial<IntelligenceState>) => {
    if (!disposed) {
      state = { ...state, ...patch };
      publish();
    }
  };
  const allowed = (method: string) => state.capabilities.includes(method);
  const content = createContentController(client, () => {
    if (!disposed) publish();
  });
  async function refresh(mode?: "paused" | "running") {
    if (disposed) return;
    const request = ++statusGeneration;
    commit({ statusBusy: true, statusError: "" });
    const results = await Promise.allSettled([
      allowed(mode ? "set_background_indexing" : "get_background_indexing")
        ? mode
          ? client("set_background_indexing", { mode })
          : client("get_background_indexing", {})
        : Promise.resolve(null),
      allowed("get_semantic_status") ? client("get_semantic_status", {}) : Promise.resolve(null),
      allowed("get_analysis_status") ? client("get_analysis_status", {}) : Promise.resolve(null),
    ]);
    if (disposed || request !== statusGeneration) return;
    const [background, semantic, analysis] = results;
    commit({
      statusBusy: false,
      background: background.status === "fulfilled" ? background.value : null,
      analysis: analysis.status === "fulfilled" ? analysis.value : null,
      semantic: semantic.status === "fulfilled" ? semantic.value : null,
      statusError: results
        .filter((r) => r.status === "rejected")
        .map((r) => errorText(r.reason))
        .join(" · "),
    });
  }
  const hybridAvailable = () =>
    allowed("search_content") &&
    Boolean(state.semantic?.available_in_binary && state.semantic.model_id);
  async function search(query: string, mode: "lexical" | "hybrid", more = false) {
    if (disposed || !allowed("search_content") || !query.trim()) return;
    if (mode === "hybrid" && !hybridAvailable()) {
      commit({ searchError: "混合搜索需要已配置的本地语义模型。" });
      return;
    }
    const cursor = more ? state.page?.page.next_cursor : undefined;
    if (more && (!cursor || state.searching || query !== state.query || mode !== state.mode))
      return;
    const request = ++searchGeneration;
    const previous = more ? state.page : null;
    if (!more) content.select(null);
    commit({ query, mode, page: previous, searching: true, searchError: "" });
    try {
      const page = await client("search_content", {
        query,
        mode,
        limit: 20,
        ...(cursor ? { cursor } : {}),
      });
      if (!disposed && request === searchGeneration)
        commit({
          searching: false,
          page: previous ? { ...page, items: [...previous.items, ...page.items] } : page,
        });
    } catch (error) {
      if (!disposed && request === searchGeneration)
        commit({ searching: false, searchError: errorText(error) });
    }
  }
  return {
    snapshot: () => state,
    content,
    allowed,
    hybridAvailable,
    refresh,
    search,
    async configureAnalysis(directory: string) {
      if (disposed || state.modelBusy || state.queueBusy || !allowed("configure_analysis_model"))
        return;
      const path = directory.trim();
      if (!path || path.length > 4096) {
        commit({ modelMessage: "请输入不超过 4096 个字符的本地模型目录。" });
        return;
      }
      const request = ++modelGeneration;
      ++statusGeneration;
      commit({
        modelBusy: true,
        statusBusy: false,
        modelMessage: "正在校验本地模型、引擎与隔离环境…",
      });
      try {
        const result = await client("configure_analysis_model", { directory: path });
        if (disposed || request !== modelGeneration) return;
        commit({
          modelBusy: false,
          analysis: null,
          modelMessage: `${result.changed ? "已配置" : "已重新验证"}本地模型 ${result.model_id}。不会自动创建分析请求。`,
        });
        await refresh();
      } catch (error) {
        if (!disposed && request === modelGeneration) {
          commit({ modelBusy: false, modelMessage: `配置失败：${errorText(error)}` });
          await refresh();
        }
      }
    },
    async runOneAnalysis() {
      if (
        disposed ||
        state.queueBusy ||
        state.modelBusy ||
        !allowed("run_analysis_jobs") ||
        !state.analysis?.configured_model ||
        (state.analysis.permission_boundary !== "linux_bubblewrap_required" &&
          state.analysis.permission_boundary !== "apple_foundation_models")
      )
        return;
      const request = ++queueGeneration;
      commit({ queueBusy: true, queueMessage: "正在处理当前资料库的一个排队分析任务…" });
      try {
        const result = await client("run_analysis_jobs", {});
        if (disposed || request !== queueGeneration) return;
        commit({
          queueBusy: false,
          queueMessage: result.processed
            ? `任务 ${result.job_id}：${result.state}。请在邮件中刷新分析结果。`
            : "没有可处理的分析任务，或处理器正忙。",
        });
        if (!disposed) await refresh();
      } catch (error) {
        if (!disposed && request === queueGeneration)
          commit({ queueBusy: false, queueMessage: errorText(error) });
      }
    },
    capabilities(values: readonly string[]) {
      ++statusGeneration;
      ++searchGeneration;
      ++queueGeneration;
      ++modelGeneration;
      content.select(null);
      commit({
        capabilities: [...values],
        background: null,
        semantic: null,
        analysis: null,
        queueBusy: false,
        queueMessage: "",
        modelBusy: false,
        modelMessage: "",
        page: null,
        statusBusy: false,
        searching: false,
        statusError: "",
        searchError: "",
      });
    },
    close() {
      ++searchGeneration;
      ++statusGeneration;
      ++queueGeneration;
      ++modelGeneration;
      content.select(null);
      commit({ searching: false, statusBusy: false, queueBusy: false, modelBusy: false });
    },
    dispose() {
      disposed = true;
      ++statusGeneration;
      ++searchGeneration;
      ++queueGeneration;
      ++modelGeneration;
      content.dispose();
    },
  };
}
