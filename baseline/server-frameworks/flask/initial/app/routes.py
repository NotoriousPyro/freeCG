from flask import Blueprint, render_template
from flask_login import login_required

bp = Blueprint("main", __name__)


@bp.route("/", methods=["GET", "POST"])
@bp.route("/index")
@login_required
def index():
    return render_template("index.html")


@bp.route("/login", methods=("POST",))
def login():
    return index()


# @bp.route("/old")
# def old(): pass
