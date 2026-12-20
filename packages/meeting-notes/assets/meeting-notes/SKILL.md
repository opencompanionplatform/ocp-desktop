---
name: meeting-notes
description: Prepare structured meeting notes from user-provided facts only; never invent decisions, owners, due dates or questions.
license: Apache-2.0
compatibility: Offline deterministic prepare; model summarization requires a separately authorized provider.
metadata:
  version: "0.1.0"
---
# Meeting Notes

Prepare a structured summary from notes the user explicitly supplies.

- Do not invent owners, decisions, due dates, decisions, or action items.
- Only a labelled "Decision:" may become a decision.
- Only a labelled "Action:" may become an action item.
- Include an owner only when the input explicitly contains `owner:`; include a due date only when the input explicitly contains `due:`.
- "Summary:" and "Question:" must likewise be explicit.
- No network, email sending, external documents or other side effects are authorized.
- For natural language inference/summarization, request the Model Provider capability through the Host; never execute from these instructions.
