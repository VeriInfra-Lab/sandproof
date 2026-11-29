"""Re-extract all four original readers at one source identity and physically check the full classifier root."""
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'ready-transaction'))
import check_outer
from capture_classifier import MODULE, capture
from prepare_classifier import ROOT_MODULE, extend
from tools.acceptance_receipts import write_json


def classifier_view(project, output, identity, cfg, fixed, tools, base_pages):
    folder = output / 'classifier'
    receipt = capture(check_outer.ready.ROOT, folder, identity, cfg, fixed, tools)
    write_json(output / 'classifier.json', receipt)
    return extend(project, base_pages, folder / 'generated' / MODULE)


if __name__ == '__main__':
    check_outer.main(extra_view=classifier_view, module=ROOT_MODULE, kind='ready-classifier')
