# Ahi

Human AI Interface: a desktop app that runs AI coding agents and draws each conversation with them visually, so the user reads diagrams, tables and charts instead of long text, and answers in the same place.

## Language

**Agent**:
An AI coding program, such as Claude Code or Codex, that the app starts and converses with.
_Avoid_: AI, assistant, model, bot

**App**:
The program that shows the window, and does nothing else.
_Avoid_: GUI, client, desk app

**CLI**:
The program without a window, whose commands an **Agent** runs in its shell and as which the **Server** runs. It never opens the window.
_Avoid_: terminal app, `ahi`

**Server**:
The program that owns the **Sessions** and runs their **Agents**, and that goes on without a window.
_Avoid_: daemon, backend

**Space**:
A group of **Terminals** and **Sessions** on the computer of its **Server**, named after the directory that its first tab is in. Several Spaces can be in the same directory.
_Avoid_: Workspace, project, folder

**Terminal**:
A shell in a **Space** that the **Server** runs and the window shows as a tab. A **Session** that the user starts by a command in it takes its place until the **Session** is closed.
_Avoid_: Pane, console

**Machine**:
A computer whose Server the window can attach to: this computer, or one reached over SSH.
_Avoid_: Host, remote

**Session**:
One conversation with one **Agent** in a **Space**. It is open until the user closes it, or ahi does as for a **Child Session**, and a closed one can be resumed.
_Avoid_: Chat, thread, pane, tab

**Clear**:
To close a **Session** and open a new one with the same **Agent** in its place. The closed one can be resumed.
_Avoid_: Reset, delete

**Session Model**:
The model the **Agent** uses to answer the next prompt in a **Session**.

**Agent Model Defaults**:
The confirmed model settings saved for one configured **Agent** on a **Machine**. New **Sessions**, including **Child Sessions**, use them on their first prompt. Reopened **Sessions** keep their own confirmed settings. A **Session** opened by a **Clear** takes those of the one it replaces.

**Context Usage**:
The percentage of the model’s context window currently occupied in a **Session**.

**Session Usage**:
The cumulative input tokens, output tokens and cost of a **Session**.

**Account Usage**:
The share of an account’s allowance consumed across its **Sessions** and other activity during a given period.

**Child Session**:
A **Session** that the **Agent** of another **Session** started. It closes by itself once its turn is over, unless the user has prompted it, and a message from another **Agent** opens it again under its **Parent**.
_Avoid_: subagent, helper, worker

**Parent**:
The **Session** whose **Agent** started a **Child Session**.

**Pane**:
The part of the window that shows one **Child Session** beside its **Parent**. Every open **Child Session** of that **Parent** has one, and it goes when the **Child Session** closes.
_Avoid_: Split, panel

**Role**:
A named set of instructions that the **Agent** of a **Child Session** works under, such as one that a plugin defines.
_Avoid_: subagent type, persona

**Command**:
What an **Agent** lists as runnable by a prompt that starts with `/` and its name, such as one of its own or a skill. A skill that the **Agent** names `$name` is the **Command** `name`, or `$name` when another **Command** has that name.
_Avoid_: slash command, action

**Queued Prompt**:
A prompt that the user gave a **Session** whose **Agent** was working, and that waits for a later turn. It is held when a turn was cancelled or failed, the **Server** restarted, or the **Agent** could not take it (it takes no images, or did not start), until the user sends it on, also with a new prompt. A message from another **Agent** is never one.
_Avoid_: Pending message, draft, letter

**Status**:
Where a **Session** stands: working (the **Agent** is busy, or that of a **Child Session** has work in the background), needs you (the **Agent** waits on the user), done (the **Agent** finished its turn and the user has not seen it), or idle (the user has).
_Avoid_: State, activity

**Reply**:
The Markdown that an **Agent** writes in one turn of a **Session**, made of prose and **Blocks**.
_Avoid_: Explanation, message, response, answer

**Block**:
A visual element inside a **Reply** or a **Question**, such as a diagram, chart, table, diff or choice, written as a fenced block of its kind.
_Avoid_: Widget, component

**Thought**:
What an **Agent** shows of its reasoning before it goes on with a **Reply** or uses a tool, often only a summary of it. It is not part of the **Reply**.
_Avoid_: Thinking, reasoning

**Thought Level**:
How much of every **Thought** the window shows, in all **Sessions**: hidden, one line or full.

**Mockup**:
A **Block** that shows a proposed screen, such as a sidebar or a dialog, as it would look. Its trees fold, and nothing else in it can be used.
_Avoid_: Wireframe, prototype, preview

**Layers**:
A **Block** that shows a system as layers from top to bottom, each of which uses those below it.
_Avoid_: Layered diagram, stack, tiers

**Focus**:
The one part of a diagram or of **Layers** that the **Reply** is about, which stands out from the rest.
_Avoid_: Highlight, accent, tone

**Tool Call**:
One use of a tool by an **Agent** in a **Session**, such as running a command or reading a file.
_Avoid_: Action, step

**Tool Group**:
Two or more **Tool Calls** in a row, of any kind, that the window folds into one line, with the **Thoughts** between them unless they are shown in full. One that edits a file is never part of it.
_Avoid_: Batch, activity

**Question**:
Markdown that an **Agent** puts to the user and then waits on until the user gives an **Answer**.
_Avoid_: Prompt, form, ask

**Answer**:
What the user chose or entered for a **Question**, returned to the **Agent**.
_Avoid_: Response, reply, result
