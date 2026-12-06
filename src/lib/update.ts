export interface UpdateInfo {
  latestVersion: string;
  releaseUrl: string;
  releaseNotes: string;
  publishedAt: string;
  installInApp: boolean;
}

const releases = "https://github.com/sexyfeifan/Whisp/releases";

export function releaseInfo(
  version: string,
  releaseNotes: string,
  publishedAt: string,
  installInApp: boolean,
): UpdateInfo {
  const releaseUrl = /^\d+\.\d+\.\d+$/.test(version)
    ? releases + "/tag/v" + version
    : releases + "/latest";
  return { latestVersion: version, releaseUrl, releaseNotes, publishedAt, installInApp };
}
