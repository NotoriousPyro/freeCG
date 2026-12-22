from fastapi import FastAPI
from routers import items

app = FastAPI()
app.include_router(items.router)


@app.get("/")
async def root():
    return {}


@app.post("/login", response_model=dict)
def login():
    return {}
