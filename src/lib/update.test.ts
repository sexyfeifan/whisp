import { describe, expect, it } from "vitest";
import { releaseInfo } from "./update";

describe("releaseInfo", () => {
  it("keeps the manual release on the official page without in-app installation", () => {
    const release = releaseInfo("2.24.13", "", "", false);
    expect(release.installInApp).toBe(false);
    expect(release.releaseUrl).toBe("https://github.com/sexyfeifan/Whisp/releases/tag/v2.24.13");
  });

  it("allows in-app installation when the updater has provided a release", () => {
    expect(releaseInfo("2.24.13", "", "", true).installInApp).toBe(true);
  });

  it("uses the official releases page when the version is not a stable tag", () => {
    expect(releaseInfo("2.24.13-beta", "", "", false).releaseUrl)
      .toBe("https://github.com/sexyfeifan/Whisp/releases/latest");
  });
});
