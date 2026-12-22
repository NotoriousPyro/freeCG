from app.routes import bp


@bp.route("/admin")
def index():
    return "admin"
