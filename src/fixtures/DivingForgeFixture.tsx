import { DelayLoop } from "../components/modes/DelayLoop";
import { makeDelayLoopSimSource } from "../ipc/delayLoop";

/** Explicit fixture only: never acquire a desktop session or change real OBS state. */
export function DivingForgeFixture(props: { params: URLSearchParams }) {
  const params = props.params;
  const seconds = Number(params.get("delay"));
  const source = makeDelayLoopSimSource({ cold: params.get("cold") === "1" });
  return <DelayLoop source={source} kiosk={params.get("kiosk") === "1"}
    delaySeconds={Number.isInteger(seconds) && seconds >= 1 && seconds <= 60 ? seconds : 12} />;
}
