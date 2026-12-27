/** Where OBS has to send its video. Every window that shows the address reads it here. */
export interface ObsPortState {
  /** The port that is really open. It is higher than 1935 if that one was busy. */
  rtmp_port?: number;
  rtmp_bind_failed?: boolean;
}

/** The address for OBS, or undefined while no port is open and any address would be wrong. */
export function obsServer(stats: ObsPortState): string | undefined {
  return stats.rtmp_bind_failed ? undefined : `rtmp://localhost:${stats.rtmp_port || 1935}/live`;
}

/** The listener tries again by itself every few seconds. */
export const noObsPort =
  "RetakeForge could not open a port for OBS, so OBS cannot connect yet. Close other RetakeForge windows. RetakeForge keeps trying by itself.";
