from flask_restful import Api, Resource

api = Api()


class Users(Resource):
    def get(self):
        return []


api.add_resource(Users, "/users", "/users/<int:id>")
