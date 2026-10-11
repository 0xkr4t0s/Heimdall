"""M2.9: full-text search over notes, evidence text and job results (CORE-007, 03 §4).

Generated tsvector columns with GIN indexes: core.note.search_tsv, evidence.item.text_extracted
(from the new text_content, filled at capture; `heimdall search reindex` fills it for older
evidence) and jobs.run_result.search_tsv. Notes and results are indexed by this migration itself.

Revision ID: 0005
Revises: 0004
Create Date: 2026-10-11 04:30:00

"""
from typing import Sequence, Union

from alembic import op
import sqlalchemy as sa
from sqlalchemy.dialects import postgresql

# Frozen copies of heimdall.core.fts.tsvector(...) and heimdall.jobs.models.RESULT_SEARCH_TSV.
NOTE_TSV = "to_tsvector('english'::regconfig, left(body_md, 200000)) || to_tsvector('simple'::regconfig, left(body_md, 200000))"
ITEM_TSV = "to_tsvector('english'::regconfig, left(text_content, 200000)) || to_tsvector('simple'::regconfig, left(text_content, 200000))"
RESULT_TSV = 'CASE WHEN kind IN (\'OcrText\', \'Transcript\') THEN NULL ELSE to_tsvector(\'english\'::regconfig, left(jsonb_path_query_array(payload, \'strict $.** ? (@.type() == "string")\')::text, 200000)) || to_tsvector(\'simple\'::regconfig, left(jsonb_path_query_array(payload, \'strict $.** ? (@.type() == "string")\')::text, 200000)) END'

# revision identifiers, used by Alembic.
revision: str = '0005'
down_revision: Union[str, Sequence[str], None] = '0004'
branch_labels: Union[str, Sequence[str], None] = None
depends_on: Union[str, Sequence[str], None] = None


def upgrade() -> None:
    """Upgrade schema."""
    op.add_column(
        'note',
        sa.Column('search_tsv', postgresql.TSVECTOR(), sa.Computed(NOTE_TSV, persisted=True)),
        schema='core',
    )
    op.create_index('ix_note_search_tsv', 'note', ['search_tsv'], schema='core', postgresql_using='gin')
    op.add_column('item', sa.Column('text_content', sa.Text(), nullable=True), schema='evidence')
    op.add_column(
        'item',
        sa.Column(
            'text_extracted', postgresql.TSVECTOR(), sa.Computed(ITEM_TSV, persisted=True)
        ),
        schema='evidence',
    )
    op.create_index(
        'ix_item_text_extracted', 'item', ['text_extracted'], schema='evidence', postgresql_using='gin'
    )
    op.add_column(
        'run_result',
        sa.Column('search_tsv', postgresql.TSVECTOR(), sa.Computed(RESULT_TSV, persisted=True)),
        schema='jobs',
    )
    op.create_index(
        'ix_run_result_search_tsv', 'run_result', ['search_tsv'], schema='jobs', postgresql_using='gin'
    )


def downgrade() -> None:
    """Downgrade schema."""
    op.drop_index('ix_run_result_search_tsv', table_name='run_result', schema='jobs')
    op.drop_column('run_result', 'search_tsv', schema='jobs')
    op.drop_index('ix_item_text_extracted', table_name='item', schema='evidence')
    op.drop_column('item', 'text_extracted', schema='evidence')
    op.drop_column('item', 'text_content', schema='evidence')
    op.drop_index('ix_note_search_tsv', table_name='note', schema='core')
    op.drop_column('note', 'search_tsv', schema='core')
