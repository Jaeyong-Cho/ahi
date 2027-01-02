# Agents write Blocks in their Replies and ask with `ahi ask`

An agent shows a diagram, chart or table by writing it as a fenced block in its ordinary Markdown reply, in Mermaid syntax for diagrams and charts, and the app draws every reply with its blocks. There is no tool for showing things, because one would split the same explanation between the reply and the tool call, and LLMs already write Markdown and Mermaid reliably. Only a question needs more than the reply: the agent runs `ahi ask` in its shell with the question as JSON on standard input, and the command waits for the user's answer and prints it. The app gives each session its own MCP server, which has no tools: its instructions teach the agent the block syntax and the commands, so the user's project files stay untouched.

Codex does not give its model the instructions of an MCP server that has no tools. It gets the same text as the system prompt of its ACP session, which codex-acp appends to the developer instructions of the user.

## Considered Options

- **A `show` tool for visuals**: the agent would have to choose between prose in the reply and visuals in a tool call.
- **A JSON component tree, as in A2UI**: more tokens and more mistakes than Markdown. What Markdown and Mermaid cannot express is the exception: a Mockup (ADR 0008) and Layers (ADR 0010).
- **Our own diagram syntax**: LLMs would have to learn it from the instructions alone.
- **ACP permission requests or MCP elicitation for questions**: neither lets a question carry Markdown and blocks, and elicitation is drawn by the agent's own UI.
- **An `ask` tool of that MCP server**: the server would need a way of its own to the app, while a command takes the socket that the other commands of ahi already use (ADR 0004) and works the same for every Agent that has a shell.

## Consequences

- A question lasts as long as its command: one that the shell ends, or whose turn ends or is cancelled, shows as cancelled. The instructions therefore have the agent give the command the longest timeout it can.
- Without a Unix socket (Windows), an agent cannot ask.
