# Contributing

External contributions require signing a Contributor License Agreement (CLA): contributors keep the copyright to their contribution, and grant the project maintainers the right to relicense that contribution under any license. Pull requests without a signed CLA will not be merged.

## Changing the database's structure

A change of structure only adds. A new table, column or index is fine. Never drop, rename or retype a column, and never change what the values in an existing column mean: put the new shape in a new column and leave the old one.

This is what lets an environment go back to an older version without putting an older database back, so nothing written since the upgrade is lost. Two things hold every change to it: `store::guarded` undoes a change of structure that took rows or columns away, and CI starts the last release on a database the new code set up (`tests/previous_release.rs`).

Removing something for good takes two releases: one that stops using it, and a later one that removes it and says in its release manifest (`back_to`) which version is now the oldest an environment can go back to.
