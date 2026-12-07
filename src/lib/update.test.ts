import { describe, expect, it } from "vitest";
import { releaseInfo } from "./update";

describe("releaseInfo", () => {
  it("keeps the manual release on the official page without in-app installation", () => {
    const release = releaseInfo("0.0.2", "", "", false);
    expect(release.installInApp).toBe(false);
    expect(release.releaseUrl).toBe("https://github.com/sexyfeifan/Whisp/releases/tag/v0.0.2");
  });

  it("allows in-app installation when the updater has provided a release", () => {
    expect(releaseInfo("0.0.2", "", "", true).installInApp).toBe(true);
  });

  it("uses the official releases page when the version is not a stable tag", () => {
    expect(releaseInfo("0.0.2-beta", "", "", false).releaseUrl)
      .toBe("https://github.com/sexyfeifan/Whisp/releases/latest");
  });
});
