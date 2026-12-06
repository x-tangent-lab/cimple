# Examples

Each folder is a mock repository that shows a representative use, with changes to it and what each one must give. The commands of its steps are stand-ins, so that no tool is needed.

- `repository/` holds the files of the repository before a change, with its description in `cimple.toml`.
- `changes/<name>/files/` holds the files that a change writes over them. A change may write none.
- `changes/<name>/expected.toml` says what the change is about, the status that `cimple run cimple.toml base=<the commit before the change>` ends with, and how each step ends. `chain` gives what follows `cimple.toml` in place of that `base`. `refusal` gives what the command says when it cannot do what it is asked.

`cargo test` runs every change of every example, in a repository made for it, and shows what the command says.
