# Agents write Blocks in their Replies and ask through MCP

An agent shows a diagram, chart or table by writing it as a fenced block in its ordinary Markdown reply, in Mermaid syntax for diagrams and charts, and the app draws every reply with its blocks. There is no tool for showing things, because one would split the same explanation between the reply and the tool call, and LLMs already write Markdown and Mermaid reliably. Only a question needs a tool: the app gives each session its own MCP server whose `ask` tool waits for the user's answer and returns it. That server's instructions teach the agent the block syntax, so the user's project files stay untouched.

## Considered Options

- **A `show` tool for visuals**: the agent would have to choose between prose in the reply and visuals in a tool call.
- **A JSON component tree, as in A2UI**: more tokens and more mistakes than Markdown.
- **Our own diagram syntax**: LLMs would have to learn it from the instructions alone.
- **ACP permission requests or MCP elicitation for questions**: neither lets a question carry Markdown and blocks, and elicitation is drawn by the agent's own UI.
