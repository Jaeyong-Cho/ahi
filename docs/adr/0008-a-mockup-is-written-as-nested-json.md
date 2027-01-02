# A Mockup is written as nested JSON

Agents showed a proposed screen as ASCII art, because none of the Blocks could hold one: Mermaid draws boxes and arrows, and loses rows, indentation and where the buttons are. So there is a Block for it, the Mockup: a `mockup` fence with a nested JSON tree, which the app draws with its own UI components. This is an exception to ADR 0002, which refused a JSON component tree for what Markdown and Mermaid can already say. Diagrams and charts stay in Mermaid, except for what it cannot lay out (ADR 0010).

An Agent makes mistakes in any syntax. An unknown type draws only its children, but JSON that cannot be parsed draws nothing. So when a turn ends with such a Mockup, the Server sends the error to the Agent as a prompt, once, and the conversation shows that in one line. If the next one fails as well, the window shows the source with a warning. The Server does not send it when the user cancelled the turn or has a prompt waiting. `ahi ask` refuses a Question with such a Mockup before the user sees it, which takes no turn.

## Considered Options

- **Tags in the style of HTML**: shorter, and its parsers forgive most mistakes. But `ahi ask` already takes JSON, and the app already has a parser for it.
- **A2UI**: it covers data binding and live updates, which a still screen does not need. It too relies on validating what the Agent wrote and returning the errors.
- **PlantUML Salt**: it has neither colors for a status nor our icons.
- **A button that asks the Agent to correct it**: it would spend no turn unasked, but the user would have to press it each time.
- **The window sends the correction**: none would be sent without a window, and two windows would send two.

## Consequences

- A correction takes a turn and tokens that the user did not ask for, at most once for each Mockup that fails.
- Colors are named by meaning, such as `warning`, so that a Mockup is readable in every theme.
- A Mockup of another program looks like ahi.
- What the user folds is kept in the memory of the window only.
