import { SegmentedControl, type SegmentedControlProps } from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";

// Toggle is a segmented control that never clips: on a narrow screen
// its choices stack, each on its own line, across the full width.
export function Toggle(props: SegmentedControlProps) {
  const narrow = useMediaQuery("(max-width: 40em)");
  return <SegmentedControl {...props} orientation={narrow ? "vertical" : "horizontal"} fullWidth={narrow || props.fullWidth} className={narrow ? "w-full" : props.className} />;
}
