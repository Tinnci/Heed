import contract from "../../shared/operation-states.json" with { type: "json" };

export function describeOperation(status: string, online: boolean) {
  const entry = Object.entries(contract.states).find(([key]) => key === status);
  const state = entry?.[1];
  if (!state)
    return {
      label: "未知操作状态",
      description: "无法解释操作状态，请检查核心版本。",
      pending: true,
    };
  return {
    label: state.label,
    description: online ? state.description : state.offline_description,
    pending: state.pending,
  };
}
