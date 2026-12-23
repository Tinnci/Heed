import protocol from "../../shared/core-protocol.json" with { type: "json" };
export function maintenanceCapabilities(capabilities: readonly string[]) {
  const backup = capabilities.includes("backup_database");
  const exportEvents = capabilities.includes("export_interactions");
  const retention = capabilities.includes("prune_shown_events");
  const missing = [
    !backup && "数据库备份",
    !exportEvents && "事件导出",
    !retention && "显示记录清理",
  ].filter(Boolean);
  return {
    backup,
    exportEvents,
    retention,
    message: missing.length
      ? `当前邮件核心不支持：${missing.join("、")}。请更新完整应用后重试。`
      : "",
  };
}

export function checkedCapabilities(hello: unknown): string[] {
  if (
    !hello ||
    typeof hello !== "object" ||
    !("protocol_version" in hello) ||
    !("schema_version" in hello) ||
    !("capabilities" in hello)
  ) {
    throw new Error("邮件核心握手无效");
  }
  if (
    hello.protocol_version !== protocol.protocol_version ||
    typeof hello.schema_version !== "number" ||
    !protocol.supported_schema_versions.includes(hello.schema_version) ||
    !Array.isArray(hello.capabilities) ||
    !hello.capabilities.every((item) => typeof item === "string")
  ) {
    throw new Error("邮件核心版本不兼容");
  }
  const capabilities = hello.capabilities.filter(
    (item): item is string => typeof item === "string",
  );
  if (
    !["list_messages", "get_message", "get_entry_operation", "search"].every((method) =>
      capabilities.includes(method),
    )
  ) {
    throw new Error("邮件核心缺少必要的阅读能力");
  }
  return capabilities;
}
