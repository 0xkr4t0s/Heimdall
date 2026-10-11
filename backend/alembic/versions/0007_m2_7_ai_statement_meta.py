"""M2.7: graph.statement.ai_meta, the model, prompt version and cited passage of AI output (AI-002).

Revision ID: 0007
Revises: 0006
Create Date: 2026-10-11 10:40:00

"""

from typing import Sequence, Union

from alembic import op
import sqlalchemy as sa
from sqlalchemy.dialects import postgresql

# revision identifiers, used by Alembic.
revision: str = "0007"
down_revision: Union[str, Sequence[str], None] = "0006"
branch_labels: Union[str, Sequence[str], None] = None
depends_on: Union[str, Sequence[str], None] = None


def upgrade() -> None:
    """Upgrade schema."""
    op.add_column(
        "statement",
        sa.Column("ai_meta", postgresql.JSONB(astext_type=sa.Text()), nullable=True),
        schema="graph",
    )
    # The proposals queue lists open AI statements by case.
    op.create_index(
        "ix_graph_statement_case_id_proposed",
        "statement",
        ["case_id", "run_id"],
        unique=False,
        schema="graph",
        postgresql_where=sa.text("ai_status = 'proposed' AND retracted_at IS NULL"),
    )


def downgrade() -> None:
    """Downgrade schema."""
    op.drop_index("ix_graph_statement_case_id_proposed", table_name="statement", schema="graph")
    op.drop_column("statement", "ai_meta", schema="graph")
