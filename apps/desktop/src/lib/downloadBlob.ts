export const BLOB_URL_REVOKE_DELAY_MS = 1000;

export function downloadBlob(
  blob: Blob,
  fileName: string,
  revokeDelayMs = BLOB_URL_REVOKE_DELAY_MS,
): boolean {
  if (
    typeof URL === "undefined" ||
    typeof URL.createObjectURL !== "function" ||
    typeof document === "undefined"
  ) {
    return false;
  }
  const url = URL.createObjectURL(blob);
  const revokeObjectURL = URL.revokeObjectURL;
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = fileName;
  document.body.appendChild(anchor);
  try {
    anchor.click();
  } finally {
    anchor.remove();
    if (typeof revokeObjectURL === "function") {
      // WebKit webviews may still be reading the blob when click() returns.
      globalThis.setTimeout(() => {
        revokeObjectURL.call(URL, url);
      }, revokeDelayMs);
    }
  }
  return true;
}
