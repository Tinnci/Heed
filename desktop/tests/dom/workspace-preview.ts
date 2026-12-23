// Test-only delayed replies around the actual preview mount/reset/pagehide path.
import { mountWorkspaceComparison } from "../../src/workspace-preview";
import { createWorkspacePreview } from "../../src/workspace-preview-model";

const sleep = () => new Promise((resolve) => setTimeout(resolve, 0));
function assert(ok: unknown, message: string): asserts ok {
  if (!ok) throw new Error(message);
}
async function until(check: () => unknown) {
  for (let i = 0; i < 200; i++) {
    if (check()) return;
    await sleep();
  }
  throw new Error(`timed out: ${check}`);
}
(window as any).runPreviewLifecycle = async () => {
  const results = [];
  for (const method of ["search", "get_message", "set_seen"])
    for (const boundary of ["reset", "pagehide"])
      for (const failure of [false, true]) {
        const root = document.createElement("div");
        document.body.append(root);
        const models: ReturnType<typeof createWorkspacePreview>[] = [],
          publications: number[] = [],
          focuses: number[] = [];
        let held = false,
          release!: () => void,
          reject!: (error: Error) => void,
          entered = false;
        const gate = new Promise<void>((resolve, no) => {
          release = resolve;
          reject = no;
        });
        const dispose = mountWorkspaceComparison(root, (publish, opened) => {
          const index = models.length;
          publications.push(0);
          focuses.push(0);
          const model = createWorkspacePreview(
            () => {
              publications[index]++;
              publish();
            },
            (id, keyboard) => {
              focuses[index]++;
              opened?.(id, keyboard);
            },
            async (name) => {
              if (index === 0 && held && name === method) {
                entered = true;
                await gate;
              }
            },
          );
          models.push(model);
          return model;
        });
        const $ = <T extends HTMLElement = HTMLElement>(selector: string) =>
          root.querySelector<T>(selector)!;
        const marker = document.createElement("button");
        marker.textContent = "focus sentinel";
        document.body.append(marker);
        try {
          await until(() => root.querySelectorAll("[data-entry]").length === 36);
          if (method === "set_seen") {
            $('[data-direction=split] [data-entry="preview-1"]').click();
            await until(() => models[0].diagnostics().events.length === 1);
          }
          held = true;
          if (method === "search") {
            const input = $<HTMLInputElement>("#split-search");
            Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(
              input,
              "联调",
            );
            input.dispatchEvent(new Event("input", { bubbles: true }));
            await sleep();
            $<HTMLFormElement>("[data-direction=split] form").requestSubmit();
          } else if (method === "get_message")
            $('[data-direction=split] [data-entry="preview-2"]').click();
          else $("[data-direction=split] .sample-seen").click();
          await until(() => entered);
          if (boundary === "reset") $("[data-direction=split] .sample-caption button").click();
          else window.dispatchEvent(new PageTransitionEvent("pagehide"));
          const before = JSON.stringify({
            diagnostics: models[0].diagnostics(),
            publications: publications[0],
            focuses: focuses[0],
          });
          if (boundary === "reset")
            await until(
              () => root.querySelectorAll("[data-direction=split] [data-entry]").length === 12,
            );
          const markup = root.innerHTML;
          marker.focus();
          if (failure) reject(new Error("synthetic delayed reply"));
          else release();
          for (let i = 0; i < 5; i++) await sleep();
          assert(
            JSON.stringify({
              diagnostics: models[0].diagnostics(),
              publications: publications[0],
              focuses: focuses[0],
            }) === before,
            "old instance continued",
          );
          assert(root.innerHTML === markup, "late result changed DOM");
          assert(document.activeElement === marker, "late result stole focus");
          if (boundary === "reset") {
            assert(
              models[3].mail.snapshot().selected === null &&
                models[3].diagnostics().operations.length === 0,
              "new instance inherited state",
            );
            $('[data-direction=focus] [data-entry="preview-3"]').click();
            await until(() => models[1].diagnostics().events.length === 1);
            assert(
              models[1].mail.snapshot().selected?.id === "preview-3",
              "other instance stopped",
            );
          } else {
            $("[data-direction=split] .sample-caption button").click();
            assert(
              root.querySelectorAll(".sample").length === 0 && models.length === 3,
              "disposed reset resurrected root",
            );
          }
          results.push({
            method,
            boundary,
            failure,
            entered,
            passed: true,
            acceptedOperations: models[0].diagnostics().operations.length,
          });
        } finally {
          dispose();
          release();
          root.remove();
          marker.remove();
        }
      }
  return { passed: true, cases: results };
};
