from fastapi import FastAPI

app = FastAPI()


@app.put("/")
async def replace_root():
    return {}
