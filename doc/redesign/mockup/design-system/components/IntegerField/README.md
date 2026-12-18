# IntegerField

The standard control for entering a whole number: a field with an optional unit and optional minimum and maximum. Every integer setting uses it; there are no per-setting steppers or fixed increments.

- Type digits. Anything else is ignored as you type, and a minus sign is allowed only when the minimum is below 0.
- ↑ and ↓ step by 1, and Shift steps by 10, within the range.
- Enter or leaving the field commits. Escape puts back the last committed value.
- Empty or out-of-range input is not committed. A message beside the field says why, for example "At most 5000", and the field gets a red outline as well, so the message never relies on colour alone.
- While the field has focus it takes every key, so window shortcuts don't fire as you type. In a keyboard-navigated list, Enter on the row focuses the field.

It provides the markup (`IntegerField`) and the behaviour (`bindIntegerFields(root, onCommit, onDone)`). The consumer stores the value in `onCommit(key, n)`, and puts focus back where it was in `onDone`.
