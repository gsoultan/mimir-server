// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Rows as a list reads them: a table's, but for the columns that can be
//! large and that a list doesn't show. The driver makes values of a JSON
//! column on the core, as the rows arrive, and there is no asking it for a
//! part of one; a column that isn't asked for costs nothing.

/// Makes a row type of a table with all of its columns but those listed after
/// `without`, which stay in the database. Turned into the table's own row,
/// those read as given there. The compiler sees to it that every column is
/// named once, so one that is added to the table is given a thought here.
macro_rules! light {
    (
        $(#[$doc:meta])*
        struct $Light:ident of $Row:ident in $table:tt {
            $($column:ident: $kind:ty,)*
        } without {
            $($left:ident: $empty:expr,)*
        }
    ) => {
        $(#[$doc])*
        #[derive(stormbreaker::Model, Debug, Clone)]
        #[storm(table = $table)]
        struct $Light {
            #[storm(primary_key)]
            id: String,
            $($column: $kind,)*
        }

        impl From<$Light> for mimir_store::$Row {
            fn from(row: $Light) -> mimir_store::$Row {
                mimir_store::$Row {
                    id: row.id,
                    $($column: row.$column,)*
                    $($left: $empty,)*
                }
            }
        }
    };
}

pub(crate) use light;
