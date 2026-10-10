"""M2.6: core.case.llm_policy takes ADR-0010's values (hosted, local_only, disabled), default hosted.

Revision ID: 0004
Revises: 0003
Create Date: 2026-10-10 18:30:00

"""
from typing import Sequence, Union

from alembic import op
import sqlalchemy as sa

# revision identifiers, used by Alembic.
revision: str = '0004'
down_revision: Union[str, Sequence[str], None] = '0003'
branch_labels: Union[str, Sequence[str], None] = None
depends_on: Union[str, Sequence[str], None] = None


def upgrade() -> None:
    """Upgrade schema."""
    op.execute("UPDATE core.case SET llm_policy = 'hosted' WHERE llm_policy NOT IN ('hosted', 'local_only', 'disabled')")
    op.alter_column('case', 'llm_policy', server_default='hosted', schema='core')
    op.create_check_constraint(
        op.f('ck_case_llm_policy'), 'case', "llm_policy IN ('hosted', 'local_only', 'disabled')", schema='core'
    )


def downgrade() -> None:
    """Downgrade schema."""
    op.drop_constraint(op.f('ck_case_llm_policy'), 'case', schema='core', type_='check')
    op.alter_column('case', 'llm_policy', server_default='default', schema='core')
    op.execute("UPDATE core.case SET llm_policy = 'default' WHERE llm_policy = 'hosted'")
