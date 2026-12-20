import { describe, expect, it } from "vitest";
import { iosVersion, platformOf, pushReadiness } from "./platform";

const IPHONE_17 = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_2 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.2 Mobile/15E148 Safari/604.1";
const IPHONE_16_3 = "Mozilla/5.0 (iPhone; CPU iPhone OS 16_3 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/16.3 Mobile/15E148 Safari/604.1";
const IPAD = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Safari/605.1.15";
const ANDROID = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Mobile Safari/537.36";

describe("platform", () => {
  it("tells iOS (iPadOS too), Android and desktop apart", () => {
    expect(platformOf(IPHONE_17)).toBe("ios");
    expect(platformOf(IPAD, 5)).toBe("ios");
    expect(platformOf(IPAD, 0)).toBe("desktop");
    expect(platformOf(ANDROID)).toBe("android");
  });

  it("reads the iOS version", () => {
    expect(iosVersion(IPHONE_17)).toBe(1702);
    expect(iosVersion(IPHONE_16_3)).toBe(1603);
    expect(iosVersion(IPAD)).toBe(1704);
    expect(iosVersion(ANDROID)).toBeNull();
  });

  it("explains what push needs on iOS: 16.4+, opened from the Home Screen", () => {
    const base = { platform: "ios" as const, secure: true, supported: true };
    expect(pushReadiness({ ...base, iosVersion: 1603, standalone: true })).toBe("ios-old");
    expect(pushReadiness({ ...base, iosVersion: 1702, standalone: false, supported: false })).toBe("ios-browser");
    expect(pushReadiness({ ...base, iosVersion: 1604, standalone: true })).toBe("ok");
    expect(pushReadiness({ ...base, iosVersion: 1702, standalone: true, secure: false })).toBe("insecure");
    expect(pushReadiness({ platform: "android", iosVersion: null, standalone: false, secure: true, supported: true })).toBe("ok");
    expect(pushReadiness({ platform: "desktop", iosVersion: null, standalone: false, secure: true, supported: false })).toBe("unsupported");
  });
});
