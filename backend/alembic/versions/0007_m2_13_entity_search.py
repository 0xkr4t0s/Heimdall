"""M2.13: entities in global search (CORE-007, ADR-0019).

A generated tsvector over each statement's value (entity references left out) with a GIN index.
Search ranks an entity by its best matching live statement.

Revision ID: 0007
Revises: 0006
Create Date: 2026-10-11 10:30:00

"""

from typing import Sequence, Union

from alembic import op
import sqlalchemy as sa
from sqlalchemy.dialects import postgresql

# Frozen copy of heimdall.graph.models.STATEMENT_SEARCH_TSV.
STATEMENT_TSV = "CASE WHEN prop_type = 'entity' THEN NULL ELSE to_tsvector('english'::regconfig, left(value, 200000)) || to_tsvector('simple'::regconfig, left(value, 200000)) END"

# revision identifiers, used by Alembic.
revision: str = "0007"
down_revision: Union[str, Sequence[str], None] = "0006"
branch_labels: Union[str, Sequence[str], None] = None
depends_on: Union[str, Sequence[str], None] = None


def upgrade() -> None:
    """Upgrade schema."""
    op.add_column(
        "statement",
        sa.Column("search_tsv", postgresql.TSVECTOR(), sa.Computed(STATEMENT_TSV, persisted=True)),
        schema="graph",
    )
    op.create_index(
        "ix_graph_statement_search_tsv", "statement", ["search_tsv"], schema="graph", postgresql_using="gin"
    )


def downgrade() -> None:
    """Downgrade schema."""
    op.drop_index("ix_graph_statement_search_tsv", table_name="statement", schema="graph")
    op.drop_column("statement", "search_tsv", schema="graph")
