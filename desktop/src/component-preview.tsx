// Development-only component fixture. No Tauri, RPC, mailbox or credentials.
import { useState } from "react";
import { createRoot } from "react-dom/client";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Badge } from "@/components/ui/badge";
import { Separator } from "@/components/ui/separator";
import "./foundation.css";

function Preview() {
  const [dark, setDark] = useState(false);
  const [query, setQuery] = useState("");
  const [result, setResult] = useState("尚未提交");
  const [submissions, setSubmissions] = useState(0);
  return (
    <main className="mx-auto max-w-4xl space-y-6 p-6">
      <header className="flex flex-wrap items-center justify-between gap-4">
        <div>
          <p className="text-sm text-muted-foreground">Heed · 组件基础</p>
          <h1 className="text-2xl font-semibold">阅读界面组件预览</h1>
        </div>
        <Button
          id="preview-theme"
          type="button"
          variant="outline"
          aria-pressed={dark}
          onClick={() => {
            document.documentElement.dataset.theme = dark ? "light" : "dark";
            setDark(!dark);
          }}
        >
          {dark ? "切换浅色" : "切换深色"}
        </Button>
      </header>
      <p className="text-sm text-muted-foreground">独立开发预览，使用合成文字，不连接邮箱。</p>
      <Separator />
      <section aria-labelledby="controls-title" className="space-y-4">
        <h2 id="controls-title" className="text-lg font-semibold">
          操作与状态
        </h2>
        <div className="flex flex-wrap gap-3">
          {(["default", "outline", "secondary", "ghost", "destructive", "link"] as const).map(
            (variant) => (
              <Button key={variant} id={`button-${variant}`} type="button" variant={variant}>
                {variant}
              </Button>
            ),
          )}
          <Button id="preview-disabled" type="button" disabled>
            暂不可用
          </Button>
          <Button id="preview-after-disabled" type="button">
            禁用后的按钮
          </Button>
          {(["default", "secondary", "outline", "ghost", "destructive", "link"] as const).map(
            (variant) => (
              <Badge key={variant} id={`badge-${variant}`} variant={variant}>
                {variant}
              </Badge>
            ),
          )}
        </div>
      </section>
      <section aria-labelledby="search-title" className="space-y-4 rounded-lg border bg-card p-5">
        <h2 id="search-title" className="text-lg font-semibold">
          输入与键盘
        </h2>
        <form
          className="flex flex-wrap items-end gap-3"
          onSubmit={(event) => {
            event.preventDefault();
            setResult(query || "空查询");
            setSubmissions((value) => value + 1);
          }}
        >
          <div className="min-w-0 flex-1 space-y-2">
            <label htmlFor="preview-query" className="text-sm font-medium">
              搜索示例
            </label>
            <Input
              id="preview-query"
              type="search"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Escape") {
                  setQuery("");
                  event.preventDefault();
                }
              }}
              aria-describedby="preview-hint"
              placeholder="输入文字，Enter 提交"
            />
          </div>
          <Button id="preview-submit" type="submit">
            提交示例
          </Button>
        </form>
        <p id="preview-hint" className="text-sm text-muted-foreground">
          Tab 移动焦点，Enter 提交，Esc 清空输入。
        </p>
        <p id="preview-result" role="status" data-submissions={submissions}>
          {result}
        </p>
      </section>
      <footer className="text-sm text-muted-foreground">
        下一步：迁移完整的邮件视图子树，保留读取、已读状态和事件契约。
      </footer>
    </main>
  );
}
document.documentElement.classList.add("heed-components");
createRoot(document.getElementById("preview")!).render(<Preview />);
