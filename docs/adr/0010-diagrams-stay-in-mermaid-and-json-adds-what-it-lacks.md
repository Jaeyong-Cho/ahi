# Diagrams stay in Mermaid, and JSON adds what it lacks

Agents drew nearly everything as the same flowchart, because the instructions named the Mermaid types and not what the user wants to understand. They now choose by that question: layers, components and how they talk, messages in order, the steps of a use case, calls between functions, states, or data. Each diagram answers one question and stays small.

Each is written in Mermaid where Mermaid has a syntax that lays it out well. Where it has none, there is a JSON Block of its own, as for the Mockup (ADR 0008). The first is Layers: a flowchart gives each layer its own width, and edges between the nodes inside put a layer out of line. Layers has no arrows, as the order of the layers says which uses which. A relation that needs an arrow is a flowchart.

What a diagram means is written and ahi chooses how it looks. Focus is `focus` in both syntaxes, a class in Mermaid and a field in JSON, and the same theme paints both.

## Considered Options

- **Every diagram in JSON**: one syntax, with a field for whatever ahi adds later. But the same two diagrams took about twice the characters in compact JSON, Agents would have to read the syntax of each kind, and nothing outside ahi would draw them. Mermaid would have to be drawn as well, for the Replies already written.
- **Only new instructions**: it costs no code, and edges between whole layers do line up. But the widths still differ, and an Agent that connects two nodes breaks the picture.
- **Agents write HTML or SVG**: any picture is possible, but the Agent computes each position and color, for many times the tokens, and the result does not follow the theme.

## Consequences

- The instructions that every Session carries have a limit of 4096 characters. They only name Layers, and `ahi-cli diagram layers` prints its syntax, so an Agent runs a command before it draws its first one. Another JSON Block is added the same way.
- The correction of ADR 0008 covers every diagram: one prompt at the end of a turn lists all the Blocks that cannot be drawn, including the Mermaid types that ahi does not draw. `ahi-cli ask` refuses a Question with any of them.
- More turns are spent on corrections than when only a Mockup was corrected.
- A kind of diagram is added when it is needed. Each Mermaid type takes a painter of its own, even where the layout already exists.
