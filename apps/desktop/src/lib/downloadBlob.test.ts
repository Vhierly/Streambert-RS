import { afterEach, describe, expect, it, vi } from "vitest";
import { BLOB_URL_REVOKE_DELAY_MS, downloadBlob } from "./downloadBlob";

describe("downloadBlob (#292)", () => {
  const originalCreate = URL.createObjectURL;
  const originalRevoke = URL.revokeObjectURL;

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
    if (originalCreate) {
      Object.defineProperty(URL, "createObjectURL", {
        configurable: true,
        writable: true,
        value: originalCreate,
      });
    } else {
      delete (URL as unknown as { createObjectURL?: unknown }).createObjectURL;
    }
    if (originalRevoke) {
      Object.defineProperty(URL, "revokeObjectURL", {
        configurable: true,
        writable: true,
        value: originalRevoke,
      });
    } else {
      delete (URL as unknown as { revokeObjectURL?: unknown }).revokeObjectURL;
    }
  });

  it("appends, clicks, removes the anchor and revokes the blob URL only after the delay", () => {
    vi.useFakeTimers();
    const createObjectURL = vi.fn(() => "blob:deferred");
    const revokeObjectURL = vi.fn();
    Object.defineProperty(URL, "createObjectURL", {
      configurable: true,
      writable: true,
      value: createObjectURL,
    });
    Object.defineProperty(URL, "revokeObjectURL", {
      configurable: true,
      writable: true,
      value: revokeObjectURL,
    });

    const clicked: { anchor: HTMLAnchorElement | null } = { anchor: null };
    let attachedAtClick = false;
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      clicked.anchor = this;
      attachedAtClick = document.body.contains(this);
    });

    const result = downloadBlob(new Blob(["payload"], { type: "text/plain" }), "payload.txt");

    expect(result).toBe(true);
    expect(createObjectURL).toHaveBeenCalledTimes(1);
    expect(clicked.anchor).not.toBeNull();
    expect(clicked.anchor?.download).toBe("payload.txt");
    expect(clicked.anchor?.href).toContain("blob:deferred");
    expect(attachedAtClick).toBe(true);
    expect(document.body.contains(clicked.anchor as unknown as Node)).toBe(false);
    expect(revokeObjectURL).not.toHaveBeenCalled();

    vi.advanceTimersByTime(BLOB_URL_REVOKE_DELAY_MS - 1);
    expect(revokeObjectURL).not.toHaveBeenCalled();

    vi.advanceTimersByTime(1);
    expect(revokeObjectURL).toHaveBeenCalledTimes(1);
    expect(revokeObjectURL).toHaveBeenCalledWith("blob:deferred");
  });

  it("returns false without throwing when blob URLs are unavailable", () => {
    Object.defineProperty(URL, "createObjectURL", {
      configurable: true,
      writable: true,
      value: undefined,
    });
    const appendSpy = vi.spyOn(document.body, "appendChild");

    expect(downloadBlob(new Blob(["payload"]), "payload.txt")).toBe(false);
    expect(appendSpy).not.toHaveBeenCalled();
  });
});
