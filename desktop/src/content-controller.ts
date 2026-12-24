import { formatCoreError } from "./core-errors.ts";
import type {
  DesktopClient,
  ContentManifest,
  DocumentChunk,
  ContentSearchPage,
  EvidencePacket,
} from "./generated/core-api";

export type ContentState = Readonly<{
  entry: string | null;
  loading: boolean;
  downloadingId: string | null;
  manifest: ContentManifest | null;
  document: DocumentChunk | null;
  evidence: EvidencePacket | null;
  error: string;
}>;

const ATTACHMENT_CHUNK_BYTES = 262144;

export function sanitizeAttachmentFilename(name: string | null | undefined): string {
  const cleaned = (name ?? "")
    .replaceAll(/[\\/]/g, "_")
    .replaceAll(/\p{Cc}/gu, "")
    .trim()
    .replace(/^\.+/, "");
  return cleaned || "attachment.bin";
}

function decodeBase64Chunk(base64: string): Uint8Array<ArrayBuffer> {
  const binary = atob(base64);
  const bytes = new Uint8Array(new ArrayBuffer(binary.length));
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

// Selection and request generations fence all late reads, including continuation.
// Reads never fetch remote content, mark Seen, or start indexing implicitly.
export function createContentController(
  client: DesktopClient,
  publish: (state: ContentState) => void,
) {
  let state: ContentState = {
    entry: null,
    loading: false,
    downloadingId: null,
    manifest: null,
    document: null,
    evidence: null,
    error: "",
  };
  let generation = 0,
    disposed = false;
  const commit = (patch: Partial<ContentState>) => {
    if (!disposed) {
      state = { ...state, ...patch };
      publish(state);
    }
  };
  async function execute(work: () => Promise<Partial<ContentState>>) {
    if (disposed) return;
    const request = ++generation;
    commit({ loading: true, error: "" });
    try {
      const next = await work();
      if (!disposed && request === generation) commit({ ...next, loading: false });
    } catch (error) {
      if (!disposed && request === generation)
        commit({ loading: false, error: formatCoreError(error) });
    }
  }
  async function read(id: string, offset = 0, version = state.manifest?.source_version) {
    const entry = state.entry;
    if (!entry || version === undefined) return;
    await execute(async () => ({
      document: await client("read_document", {
        entry_id: entry,
        id,
        offset,
        max_chars: 4000,
        if_source_version: version,
      }),
    }));
  }
  return {
    snapshot: () => state,
    select(entry: string | null) {
      ++generation;
      commit({
        entry,
        manifest: null,
        document: null,
        evidence: null,
        loading: false,
        downloadingId: null,
        error: "",
      });
    },
    async refresh() {
      const entry = state.entry;
      if (entry)
        await execute(async () => ({
          manifest: await client("get_content_manifest", { entry_id: entry }),
          document: null,
          evidence: null,
        }));
    },
    read,
    invalidateEvidence() {
      ++generation;
      commit({ evidence: null, loading: false, error: "" });
    },
    async prepareEvidence(attachmentIds: string[] = []) {
      const entry = state.entry,
        version = state.manifest?.source_version;
      if (!entry || version === undefined) return;
      await execute(async () => ({
        evidence: await client("get_message_evidence", {
          entry_id: entry,
          include_body: true,
          attachment_ids: attachmentIds,
          if_source_version: version,
          max_passages: 8,
          max_documents: 8,
          max_chars: 8000,
        }),
      }));
    },
    async more() {
      const d = state.document;
      if (d?.next_offset != null) await read(d.id, d.next_offset, d.source_version);
    },
    async openHit(hit: ContentSearchPage["items"][number]) {
      this.select(hit.entry_id);
      await read(hit.document_id, hit.locator.start, hit.source_version);
    },
    async cancelJobs() {
      await execute(async () => {
        await client("cancel_index_jobs", {});
        return {};
      });
    },
    async downloadAttachment(id: string, filename?: string | null) {
      const entry = state.entry;
      const version = state.manifest?.source_version;
      if (disposed || !entry || version === undefined || state.downloadingId) return null;
      const request = generation;
      commit({ downloadingId: id, error: "" });
      try {
        const parts: Uint8Array<ArrayBuffer>[] = [];
        let total = 0;
        const fetchFrom = async (offset: number): Promise<boolean> => {
          const chunk = await client("read_attachment", {
            entry_id: entry,
            id,
            offset,
            max_bytes: ATTACHMENT_CHUNK_BYTES,
            if_source_version: version,
          });
          if (disposed || request !== generation) return false;
          const bytes = decodeBase64Chunk(chunk.data);
          parts.push(bytes);
          total += bytes.byteLength;
          if (chunk.next_offset == null) return true;
          if (chunk.next_offset <= offset) {
            throw new Error("附件分页偏移未前进，已中止下载。");
          }
          return fetchFrom(chunk.next_offset);
        };
        if (!(await fetchFrom(0))) return null;
        const safeName = sanitizeAttachmentFilename(filename);
        const blob = new Blob(parts, { type: "application/octet-stream" });
        const url = URL.createObjectURL(blob);
        try {
          const link = document.createElement("a");
          link.href = url;
          link.download = safeName;
          link.rel = "noopener";
          link.click();
        } finally {
          window.setTimeout(() => URL.revokeObjectURL(url), 1000);
        }
        if (!disposed && request === generation) commit({ downloadingId: null });
        return { filename: safeName, bytes: total };
      } catch (error) {
        if (!disposed && request === generation) {
          commit({ downloadingId: null, error: formatCoreError(error) });
        }
        return null;
      }
    },
    dispose() {
      disposed = true;
      ++generation;
    },
  };
}
