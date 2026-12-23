---
title: Module System
description: How RetakeForge modules fit into zones and adapt to the available space.
---

:::note
This page documents the zone-and-module layout architecture retained in the legacy prototype (`?ui=legacy`). The default RetakeForge workspace currently uses the four-mode `AppFrame` shell (Capture-Edit, Cull, Review, and Export-Prep).
:::

Each core UI component in RetakeForge is an independent **module**. You can dock a module in any zone, and it adapts to the available space.

## Modules

| Module | Description | Rendering Variants |
|--------|-------------|-------------------|
| **Viewport** | Live feed / take preview | Full panel, compact preview, thumbnail |
| **Segment Browser** | Segment cards + take rows | Full panel, compact list, collapsed strip |
| **Action Bar** | Retry, New Segment, Pause, markers | Full strip with labels, compact floating buttons, mini icon row |
| **Minimap** | Segment overview bars | Full panel, corner HUD overlay |
| **Export Bar** | Summary stats + Export button | Full strip, compact button, hidden |
| **Buffer Gauge** | Buffer fill visualization | Inline bar, compact number |
| **Marker Panel** | Marker taxonomy buttons | Grid, compact row |

## Behavioral Thresholds

Modules switch between rendering variants based on the size of their containing zone. Each layout stores **per-module thresholds** that define when a variant activates.

Example: The Action Bar shows full labels when its zone is wider than 400px, switches to icon-only buttons below 400px, and becomes a floating overlay when the zone is zeroed.

These thresholds are configurable per layout in the Layout Editor.

## Module Capabilities

1. **Dock:** Place a module in any zone.
2. **Resize:** Move a zone border to change the space available to the module.
3. **Variant switch:** The module changes its layout when the zone crosses a size threshold.
4. **Overlay migration:** When you collapse a zone completely, its module appears over the Viewport.

### Future capabilities

5. **Drag:** Available zones would light up as you drag a module between them.
6. **Pop out:** You could move a module into a separate desktop window.
7. **Phone remote:** You could open the Marker Panel as a web app on your phone.

## Implementation

Each module is a standalone SolidJS component. It receives state through props and context, so it can move to a different position in the DOM tree without changing how it gets its data.

Layout state is stored as JSON: module positions, zone sizes, and behavioral thresholds.
