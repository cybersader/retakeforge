/** Where OBS has to send its video. Every window that shows the address reads it here. */
export interface ObsPortState {
  /** The port that is really open, which is not always 1935. Missing or 0 until the listener has reported it. */
  rtmp_port?: number;
  rtmp_bind_failed?: boolean;
}

/** The address for OBS, or undefined while no port is known to be open. Any address would be a guess then. */
export const obsServer = (stats: ObsPortState): string | undefined =>
  stats.rtmp_bind_failed || !stats.rtmp_port ? undefined : `rtmp://localhost:${stats.rtmp_port}/live`;

export const gettingReady = "RetakeForge is getting ready for OBS.";
/** The listener tries again by itself every few seconds. */
export const noObsPort = "RetakeForge cannot receive video from OBS, because other programs use ports 1935 to 1940. " +
  "Close such a program, and RetakeForge connects by itself.";
/** What to say instead of the address. */
export const obsWaiting = (stats: ObsPortState) => stats.rtmp_bind_failed ? noObsPort : gettingReady;
