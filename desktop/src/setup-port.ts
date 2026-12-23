// Once edited, a port belongs to the user, even when it equals a standard port.
export function createSetupPort() {
  let custom = false;
  return {
    edited() {
      custom = true;
    },
    select(transport: string): string | undefined {
      if (custom) return undefined;
      return transport === "implicit_tls" ? "993" : "143";
    },
  };
}
