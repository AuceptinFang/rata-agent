---
name: spider-solitaire guide
description: 当你需要玩“蜘蛛纸牌”游戏时，务必首先加载此技能。
---

# spider-solitaire

Use this skill when the user asks to play Spider Solitaire, 蜘蛛纸牌, or asks the agent to operate the spider MCP game.

## Available Tools

The spider MCP server tools are registered with the `mcp_spider_` prefix.

### `mcp_spider_spider_observe`

Return the public board state as JSON text. Face-down cards are not revealed; only hidden counts are shown.

Arguments:

```json
{}
```

### `mcp_spider_spider_legal_moves`

Return legal visible-card moves and whether dealing is allowed.

Arguments:

```json
{}
```

### `mcp_spider_spider_move`

Move one legal visible sequence.

Arguments:

```json
{ "from_col": 1, "from_row": 0, "to_col": 0 }
```

Fields:

| Field | Meaning |
| --- | --- |
| `from_col` | Source column, `0..9` |
| `from_row` | Source row in that column |
| `to_col` | Destination column, `0..9` |

### `mcp_spider_spider_deal`

Deal one stock row to all ten columns.

Arguments:

```json
{}
```

### `mcp_spider_spider_undo`

Undo the previous mutating action.

Arguments:

```json
{}
```

Call repeatedly for multiple undo steps.

### `mcp_spider_spider_new_game`

Start a new game.

Arguments:

```json
{ "num_suits": 1 }
```

`num_suits` must be `1`, `2`, or `4`. Prefer `1` unless the user asks for harder modes.

## Standard Operating Procedure

When deciding the next action, follow this loop:

1. Observe:
   - Call `mcp_spider_spider_observe`.
   - If needed, Call `mcp_spider_spider_legal_moves`.
2. Evaluate:
   - Do not move randomly.
   - Score every legal move by the strategy below.
3. Execute:
   - Choose the highest-value move and call `mcp_spider_spider_move`.
4. Stuck handling:
   - If no useful legal move exists, inspect whether empty columns can help reorganize.
   - Only call `mcp_spider_spider_deal` when there are no valuable moves and dealing is allowed.

## Strategy

Priority order:

1. Adjust the sequence without cost
   Always make adjustments that organize your sequences without blocking other cards or consuming empty columns.
2. Reveal hidden cards.
   Any move that uncovers a face-down card is usually great.
3. Create empty columns.
   Empty columns are high-value temporary workspaces. Avoid filling them with low-value single cards unless it enables a stronger move.
4. Build in-suit sequences.
   Prefer same-suit descending sequences because they remain movable.
5. Build out-of-suit sequences only when needed.
   Mixed-suit stacks can block future movement. Use them only to reveal hidden cards, create empty columns, or escape a dead position.
6. Avoid premature dealing.
   Dealing covers all columns with new cards and can destroy useful sequences. Deal only after exhausting valuable moves.
7. Avoid loops.
   Do not move equivalent cards back and forth unless it unlocks a specific improvement.

## Recovery

- If a move worsens the board, call `mcp_spider_spider_undo`.
- If the game is stuck after several attempts and dealing is impossible or harmful, call `mcp_spider_spider_new_game` with `{ "num_suits": 1 }`.
