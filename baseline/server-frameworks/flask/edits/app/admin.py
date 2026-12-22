from app.routes import bp


@bp.route("/admin/home")
def home():
    return "admin"
