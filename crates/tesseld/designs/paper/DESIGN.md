---
version: alpha
name: Paper
description: Warm, soft and friendly. For apps with a little character.
colors:
  primary: "#1F2125"
  on-primary: "#FBF8F2"
  light:
    window: "#FBF8F2"
    panel: "#F0EAE0"
    raised: "#FFFEFB"
    text: "#1F2125"
    quiet: "#6A645B"
    line: "#E6E0D5"
    selected: "#E1DACE"
  dark:
    primary: "#F2EEE6"
    on-primary: "#14120F"
    window: "#14120F"
    panel: "#0B0A08"
    raised: "#1E1B17"
    text: "#F2EEE6"
    quiet: "#A39C90"
    line: "#2C2823"
    selected: "#2A2621"
  waiting: "#C26A35"
  working: "#4558B8"
  done: "#3B8A4E"
  failed: "#C94A42"
typography:
  title:
    fontFamily: Figtree
    fontSize: 15px
    fontWeight: 600
    lineHeight: 22px
  body:
    fontFamily: Figtree
    fontSize: 14px
    fontWeight: 400
    lineHeight: 20px
  strong:
    fontFamily: Figtree
    fontSize: 14px
    fontWeight: 500
    lineHeight: 20px
  small:
    fontFamily: Figtree
    fontSize: 13px
    fontWeight: 400
    lineHeight: 18px
  code:
    fontFamily: JetBrains Mono
    fontSize: 12.5px
    fontWeight: 400
    lineHeight: 19px
rounded:
  sm: 6px
  md: 9px
  lg: 14px
spacing:
  xs: 4px
  sm: 8px
  md: 12px
  lg: 20px
  xl: 28px
  row: 48px
  control: 30px
motion:
  quick:
    duration: 160ms
    timingFunction: ease-out
components:
  button:
    backgroundColor: "{colors.light.panel}"
    textColor: "{colors.light.text}"
    typography: "{typography.strong}"
    rounded: "{rounded.md}"
    height: "{spacing.control}"
    padding: 0 13px
  button-primary:
    backgroundColor: "{colors.primary}"
    textColor: "{colors.on-primary}"
    typography: "{typography.strong}"
    rounded: "{rounded.md}"
    height: "{spacing.control}"
    padding: 0 13px
  card:
    backgroundColor: "{colors.light.raised}"
    rounded: "{rounded.lg}"
    padding: 16px
  row:
    typography: "{typography.body}"
    height: "{spacing.row}"
    padding: 0 20px
---

## Overview
Paper on a desk. The window is warm off-white, the sidebar a shade deeper, and content sits on slightly brighter sheets. It should feel hand-kept: soft, unhurried and exact.

## Colors
Every neutral is warm; there is no pure grey, white or black. The main action is near black. Colour belongs to status and to pictures, so both stand out against the paper.

## Typography
A round, friendly family at 14 px. Weight does the work of size. Code, paths and ids use the code face.

## Layout
Page edges are 20 px. The page is one sheet with rounded corners set into the sidebar colour, and its header is part of the sheet, held by a hairline. Rows are 48 px with room for a second quiet line.

## Elevation & Depth
Sheets have a hairline and almost no shadow. Things that float have a soft warm one.

## Shapes
Round, and rounder as things get bigger: 6 px tags, 9 px controls, 14 px cards.

## Motion & Micro-interaction
Gentle, about 160 ms. Only what is running keeps moving.

## Voice & Content Strategy
Sentence case, everyday words. Friendly by being clear, never by being cute.

## Components
Buttons are filled with the sidebar shade and have no border; the main one is near black. Cards are for things that stand alone; anything that repeats is a row.

## Do's and Don'ts
- Do give people, projects or agents a small picture of their own.
- Do let whole areas be empty.
- Don't mix in cool greys or pure white.
- Don't put a card inside a card.
