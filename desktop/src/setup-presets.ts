export type SetupPresetId = "icloud" | "gmail" | "fastmail" | "qq" | "netease163" | "custom";

export type SetupProviderPreset = {
  id: SetupPresetId;
  label: string;
  host: string;
  port: string;
  transport: "implicit_tls" | "start_tls" | "local_plaintext";
  mailbox: string;
  domains: readonly string[];
  passwordHint: string;
};

export const setupProviderPresets: readonly SetupProviderPreset[] = [
  {
    id: "icloud",
    label: "iCloud",
    host: "imap.mail.me.com",
    port: "993",
    transport: "implicit_tls",
    mailbox: "INBOX",
    domains: ["icloud.com", "me.com", "mac.com"],
    passwordHint: "请在 Apple 账户安全设置中生成“App 专用密码”，不要使用 Apple ID 主密码。",
  },
  {
    id: "gmail",
    label: "Gmail",
    host: "imap.gmail.com",
    port: "993",
    transport: "implicit_tls",
    mailbox: "INBOX",
    domains: ["gmail.com", "googlemail.com"],
    passwordHint: "需开启两步验证并在 Google 账号中创建“应用专用密码”，同时确保已启用 IMAP。",
  },
  {
    id: "fastmail",
    label: "Fastmail",
    host: "imap.fastmail.com",
    port: "993",
    transport: "implicit_tls",
    mailbox: "INBOX",
    domains: ["fastmail.com", "fastmail.fm", "fastmail.org"],
    passwordHint: "请在 Fastmail 设置 → 隐私与安全中创建仅限 IMAP 的应用密码。",
  },
  {
    id: "qq",
    label: "QQ 邮箱",
    host: "imap.qq.com",
    port: "993",
    transport: "implicit_tls",
    mailbox: "INBOX",
    domains: ["qq.com", "foxmail.com"],
    passwordHint: "需在 QQ 邮箱网页端开启 IMAP 服务，并填写生成的 16 位授权码。",
  },
  {
    id: "netease163",
    label: "163 邮箱",
    host: "imap.163.com",
    port: "993",
    transport: "implicit_tls",
    mailbox: "INBOX",
    domains: ["163.com", "126.com", "yeah.net"],
    passwordHint: "需在网易邮箱网页端开启 IMAP/SMTP 服务，并填写客户端授权密码。",
  },
  {
    id: "custom",
    label: "自定义 IMAP",
    host: "",
    port: "993",
    transport: "implicit_tls",
    mailbox: "INBOX",
    domains: [],
    passwordHint: "请填写服务商提供的 IMAP 服务器地址、端口及登录密码或应用专用密码。",
  },
];

export function detectSetupPreset(username: string): SetupProviderPreset | null {
  const trimmed = username.trim().toLowerCase();
  const at = trimmed.lastIndexOf("@");
  if (at <= 0 || at === trimmed.length - 1) return null;
  const domain = trimmed.slice(at + 1);
  return setupProviderPresets.find((preset) => preset.domains.includes(domain)) ?? null;
}

export function findSetupPresetById(id: SetupPresetId): SetupProviderPreset {
  return (
    setupProviderPresets.find((preset) => preset.id === id) ??
    setupProviderPresets[setupProviderPresets.length - 1]
  );
}
