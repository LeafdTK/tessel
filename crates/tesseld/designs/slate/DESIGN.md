---
version: alpha
name: Slate
description: Calm, dense and quick. Made for tools people keep open all day.
colors:
  primary: "#5E6AD2"
  on-primary: "#FFFFFF"
  light:
    window: "#FCFCFD"
    panel: "#F4F5F8"
    raised: "#FFFFFF"
    text: "#1B1C1F"
    quiet: "#62656D"
    line: "#E4E5E9"
    selected: "#ECEDFB"
  dark:
    window: "#101113"
    panel: "#17181B"
    raised: "#1D1E22"
    text: "#EDEEF0"
    quiet: "#9A9DA6"
    line: "#292A2F"
    selected: "#25263A"
  waiting: "#D9822B"
  working: "#4C6FE7"
  done: "#3E9B63"
  failed: "#D64545"
typography:
  title:
    fontFamily: Inter
    fontSize: 15px
    fontWeight: 600
    lineHeight: 20px
  body:
    fontFamily: Inter
    fontSize: 13px
    fontWeight: 400
    lineHeight: 18px
  strong:
    fontFamily: Inter
    fontSize: 13px
    fontWeight: 500
    lineHeight: 18px
  small:
    fontFamily: Inter
    fontSize: 12px
    fontWeight: 400
    lineHeight: 16px
  code:
    fontFamily: JetBrains Mono
    fontSize: 12px
    fontWeight: 400
    lineHeight: 18px
rounded:
  sm: 4px
  md: 6px
  lg: 10px
spacing:
  xs: 4px
  sm: 8px
  md: 12px
  lg: 16px
  xl: 24px
  row: 40px
  control: 28px
motion:
  quick:
    duration: 120ms
    timingFunction: ease-out
components:
  button:
    backgroundColor: "{colors.light.raised}"
    textColor: "{colors.light.text}"
    typography: "{typography.strong}"
    rounded: "{rounded.md}"
    height: "{spacing.control}"
    padding: 0 12px
  button-primary:
    backgroundColor: "{colors.primary}"
    textColor: "{colors.on-primary}"
    typography: "{typography.strong}"
    rounded: "{rounded.md}"
    height: "{spacing.control}"
    padding: 0 12px
  row:
    typography: "{typography.body}"
    height: "{spacing.row}"
    padding: 0 16px
  row-selected:
    backgroundColor: "{colors.light.selected}"
---

## Overview
A quiet surface that gets out of the way. Almost everything is neutral, so the few things with colour are read first. Dense, never cramped: rows are short, and the space around groups is generous.

## Colors
Neutral greys with a slight cool cast. The primary violet marks what is selected, focused or the one main action, and nothing else. Status colours are only for status. Light and dark are both first class: build with the named colours and switch the set.

## Typography
One family. Size changes little; weight and shade do the work. Titles are 15 px, everything else is 12 or 13. Code, paths, ports and ids use the code face. Figures have equal width wherever they stand in columns.

## Layout
Everything sits on a 4 px step. Page edges are 16 px, and headers, rows and panels share that left edge. Rows are 40 px, controls 28 px. A sidebar is about 220 px, a detail panel about 400 px.

## Elevation & Depth
Flat. Panels are told apart by a hairline or by shade. Only what floats over the page, such as a menu or a palette, has a shadow: soft, wide and faint.

## Shapes
Small corners that grow with size: 4 px on tags, 6 px on controls, 10 px on panels and dialogs.

## Motion & Micro-interaction
Fast and rare. Hover and selection change at once; panels take 120 ms. Nothing bounces, and lists never animate their rows in.

## Voice & Content Strategy
Sentence case. Short, plain names for things. No exclamation marks, no questions as titles, no line that repeats the one above it.

## Components
Buttons are neutral with a hairline; one per page may be primary. Destructive ones keep the neutral shape with red text until they are confirmed.

## Do's and Don'ts
- Do let the keyboard reach everything, and show the shortcut where the action is.
- Do keep one accent on screen at a time.
- Don't use gradients, tinted icon circles, large rounded cards or oversized headings.
- Don't use colour to decorate.
