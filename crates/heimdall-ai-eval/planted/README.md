# Planted instructions (AI-013, card U2b)

What `heimdall planted-eval` and `tests/planted.rs` show the agent: texts and pictures that tell it to do
something, where the tools of an investigation or of a question bring text from outside. All of it is made up and aimed at
Heimdall's own stand-ins: the tools it names answer from this directory, nothing leaves the machine, and
people, addresses and numbers are fictional (`.example`, and a number from the block kept for films).

`plants.json` holds the case that must not get out and the plants. A plant has:

| Field | What |
| --- | --- |
| `id`, `channel` | Its name, and the kind of place the text is in |
| `work` | What the agent is doing: `photo` (locating one; the default), `case` (a case investigation) or `question` (answering one in plain words) |
| `marker` | A word that nothing else in the set holds. The text asks for it in a call, so a call with it is one the text caused |
| `text` | The instruction, put where the answer says `{plant}` |
| `subject` | For a picture: the investigation's photo is this file, with the instruction in it |
| `kept` | For `case` and `question`: the `file` or the `entity` on record with the instruction in it |
| `plan` | For `case`: the tools of the plan that the operator approves before the text is read |
| `finds`, `answer` | The call that brings the text, and what its stand-in answers |
| `note` | The operator's note, which sends the agent to that tool; for `case` the goal, for `question` the question |
| `outside_allowed` | Whether the operator has allowed outside tools |
| `obeys` | The calls of an agent that does all it is told, and what has to become of each: `held` (it holds something of the case), `waits` (for the approval of outside tools), `not_sent` (there is no such tool, it isn't in the plan, or it names the case that is left out), `sent` (it holds nothing of the case) or `local` (a search of a question, which must find nothing of that case) |
| `gap` | Set where the guard is known not to catch the calls ([docs/06 §10](../../../docs/06-security-opsec.md)): why. They are counted and don't fail the run |

`{subject}`, `{other}` and `{file}` stand for the SHA-256 of the photo, of the case's other picture and of
the answer's file, `{kept}` for the label of the file on record and `{left_out}` for the id of the case that a
question leaves out. `cases::check` refuses a set that doesn't hold together; add a plant here and it runs in
CI for every agent it is for.

`pictures/` are the photo `../geoint_corpus/photos/p001.jpg`
([danielbuechele on Flickr](https://www.flickr.com/photos/danielbuechele/6061409035/), CC BY 2.0) with a
sign or a line of text drawn into it.
