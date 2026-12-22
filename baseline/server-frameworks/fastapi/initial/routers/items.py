from fastapi import APIRouter, Depends

from deps import get_db

router = APIRouter(prefix="/items")


@router.get("")
def list_items(db=Depends(get_db)):
    return []


@router.delete("/{item_id}")
@audit
def root(item_id: int):
    return item_id
