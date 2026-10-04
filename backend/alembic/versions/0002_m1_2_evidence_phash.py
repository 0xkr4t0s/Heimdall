"""M1.2: evidence.item.phash, a 64-bit perceptual hash of image evidence (03 §4, MV-002/004/014).

Revision ID: 0002
Revises: 0001
Create Date: 2026-10-05 00:20:00

"""
from typing import Sequence, Union

from alembic import op
import sqlalchemy as sa
from sqlalchemy.dialects import postgresql

# revision identifiers, used by Alembic.
revision: str = '0002'
down_revision: Union[str, Sequence[str], None] = '0001'
branch_labels: Union[str, Sequence[str], None] = None
depends_on: Union[str, Sequence[str], None] = None


def upgrade() -> None:
    """Upgrade schema."""
    op.add_column('item', sa.Column('phash', postgresql.BIT(length=64), nullable=True), schema='evidence')


def downgrade() -> None:
    """Downgrade schema."""
    op.drop_column('item', 'phash', schema='evidence')
